/*
 * Copyright (C) Canonical, Ltd.
 *
 * This program is free software; you can redistribute it and/or modify
 * it under the terms of the GNU General Public License as published by
 * the Free Software Foundation; version 3.
 *
 * This program is distributed in the hope that it will be useful,
 * but WITHOUT ANY WARRANTY; without even the implied warranty of
 * MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
 * GNU General Public License for more details.
 *
 * You should have received a copy of the GNU General Public License
 * along with this program.  If not, see <http://www.gnu.org/licenses/>.
 *
 */

#include "base_virtual_machine.h"
#include "sshfs_mount_handler.h"

#include <multipass/availability_zone.h>
#include <multipass/cloud_init_iso.h>
#include <multipass/constants.h>
#include <multipass/exceptions/file_open_failed_exception.h>
#include <multipass/exceptions/ip_unavailable_exception.h>
#include <multipass/exceptions/snapshot_exceptions.h>
#include <multipass/exceptions/ssh_exception.h>
#include <multipass/exceptions/timeout_exception.h>
#include <multipass/exceptions/virtual_machine_state_exceptions.h>
#include <multipass/file_ops.h>
#include <multipass/format.h>
#include <multipass/logging/log.h>
#include <multipass/platform.h>
#include <multipass/snapshot.h>
#include <multipass/ssh/plain_ssh_process.h>
#include <multipass/ssh/plain_ssh_session.h>
#include <multipass/ssh/ssh_key_provider.h>
#include <multipass/top_catch_all.h>
#include <multipass/vm_specs.h>
#include <multipass/vm_status_monitor.h>
#include <scope_guard.hpp>

#include <yaml-cpp/yaml.h>

#include <QDir>
#include <QRegularExpression>
#include <QString>

#include <chrono>
#include <functional>
#include <mutex>
#include <optional>
#include <ranges>
#include <stdexcept>
#include <string>
#include <unordered_map>
#include <unordered_set>

namespace mp = multipass;
namespace mpl = multipass::logging;
namespace mpu = multipass::utils;

using namespace std::chrono_literals;

namespace
{
using St = mp::VirtualMachine::State;
constexpr auto snapshot_extension = "snapshot.json";
constexpr auto head_filename = "snapshot-head";
constexpr auto count_filename = "snapshot-count";
constexpr auto yes_overwrite = true;

// Which states we EXPECT from the backend (left) when VM is in state:(right)
// Because they are expected, the VM state should not change
const std::unordered_map<St, std::unordered_set<St>> backend_to_multipass_equivalence = {
    // Unavailable state should block all operations and backend should only report stopped.
    // If another state is reported by the backend, that is a bug that should be made visible.
    {{St::stopped}, {St::stopped, St::unavailable}},
    {{St::starting}, {St::starting}},
    {{St::running},
     {St::running,
      St::delayed_shutdown,
      St::unknown,
      St::starting,
      St::restarting,
      St::suspending}}, // backend should never change from these states to running
    {{St::restarting}, {St::restarting}},
    {{St::suspending}, {St::suspending}},
    {{St::suspended}, {St::suspended}},
    // unavailable and unknown are not here, they should never be reasonably reported by the
    // backend, they are a multipass abstraction
};

void assert_vm_stopped([[maybe_unused]] St state)
{
    assert(state == St::stopped);
}

mp::Path derive_head_path(const QDir& snapshot_dir)
{
    return snapshot_dir.filePath(head_filename);
}

void update_parents_rollback_helper(const std::shared_ptr<mp::Snapshot>& deleted_parent,
                                    std::vector<mp::Snapshot*>& updated_parents)
{
    for (auto snapshot : updated_parents)
        snapshot->set_parent(deleted_parent);
}

std::string trimmed_contents_of(const QString& file_path)
{
    return mpu::trim(mpu::contents_of(file_path));
}

template <typename ExceptionT>
mpu::TimeoutAction log_and_retry(const ExceptionT& e,
                                 const mp::VirtualMachine* vm,
                                 mpl::Level log_level = mpl::Level::trace)
{
    assert(vm);
    mpl::log_message(log_level, vm->get_name(), e.what());
    return mpu::TimeoutAction::retry;
};

bool cloud_init_expects_shutdown(const mp::Path& cloud_init_iso, const std::string& vm_name)
{
    try
    {
        mp::CloudInitIso iso;
        iso.read_from(MP_PLATFORM.qstr_to_path(cloud_init_iso));
        return mpu::expects_shutdown_from_cloud_init(YAML::Load(iso.at("user-data")));
    }
    catch (const std::exception& e)
    {
        mpl::warn(vm_name, "Could not read cloud-init user-data: {}", e.what());
        return false;
    }
}
} // namespace

mp::BaseVirtualMachine::BaseVirtualMachine(const std::string& vm_name,
                                           const VirtualMachineDescription& vm_desc,
                                           VMStatusMonitor& monitor,
                                           const SSHKeyProvider& key_provider,
                                           AvailabilityZone& zone,
                                           const Path& instance_dir)
    : BaseVirtualMachine(zone.is_available() ? St::stopped : St::unavailable,
                         vm_name,
                         vm_desc,
                         monitor,
                         key_provider,
                         zone,
                         instance_dir)
{
}

mp::BaseVirtualMachine::BaseVirtualMachine(St state,
                                           const std::string& vm_name,
                                           const VirtualMachineDescription& vm_desc,
                                           VMStatusMonitor& monitor,
                                           const SSHKeyProvider& key_provider,
                                           AvailabilityZone& zone,
                                           const Path& instance_dir)
    : vm_name{vm_name},
      desc{vm_desc},
      monitor{monitor},
      key_provider{key_provider},
      zone{zone},
      instance_dir{instance_dir},
      state{state},
      mounts{vm_name,
             [this](const std::string& target, const VMMount& mount) {
                 return make_mount_handler(target, mount);
             },
             [this](const VMMountMap& specs) {
                 // A failure to record the change must not leave the mounts half-updated
                 top_catch_all(this->vm_name,
                               [&] { this->monitor.on_mounts_changed(this->vm_name, specs); });
             }}
{
}

mp::BaseVirtualMachine::~BaseVirtualMachine()
{
    assert(mounts.empty() && "concrete backends must unload_mounts() in their destructors");
}

mp::VMMountMap mp::BaseVirtualMachine::get_mounts() const
{
    return mounts.specs();
}

std::unordered_map<std::string, std::string> mp::BaseVirtualMachine::get_mount_errors() const
{
    return mounts.errors();
}

void mp::BaseVirtualMachine::add_mount(const std::string& target,
                                       const VMMount& mount,
                                       ServerVariant server)
{
    mounts.add(target, mount, server, fetch_state() == State::running);
}

void mp::BaseVirtualMachine::remove_mount(const std::string& target)
{
    mounts.remove(target);
}

std::vector<std::pair<std::string, std::string>> mp::BaseVirtualMachine::remove_all_mounts()
{
    return mounts.remove_all();
}

mp::MountActivationResult mp::BaseVirtualMachine::activate_mounts(ServerVariant server)
{
    return mounts.activate_all(server);
}

void mp::BaseVirtualMachine::stop_mounts()
{
    mounts.stop_all();
}

void mp::BaseVirtualMachine::load_mounts()
{
    auto rollback = sg::make_scope_guard([this]() noexcept { mounts.unload(); });
    mounts.load(desc.mounts);
    desc.mounts.clear();
    rollback.dismiss();
}

void mp::BaseVirtualMachine::prepare_mounts()
{
    mounts.prepare_all();
}

void mp::BaseVirtualMachine::unload_mounts()
{
    mounts.unload();
}

std::unique_ptr<mp::MountHandler>
mp::BaseVirtualMachine::make_mount_handler(const std::string& target, const VMMount& mount)
{
    if (mount.get_mount_type() == VMMount::MountType::Classic)
        return std::make_unique<SSHFSMountHandler>(this, &key_provider, target, mount);

    return make_native_mount_handler(target, mount);
}

void mp::BaseVirtualMachine::apply_extra_interfaces_and_instance_id_to_cloud_init(
    const std::string& default_mac_addr,
    const std::vector<NetworkInterface>& extra_interfaces,
    const std::string& new_instance_id) const
{
    const std::filesystem::path cloud_init_path =
        std::filesystem::path{instance_dir.absolutePath().toStdString()} / cloud_init_file_name;

    MP_CLOUD_INIT_FILE_OPS.update_cloud_init_with_new_extra_interfaces_and_new_id(default_mac_addr,
                                                                                  extra_interfaces,
                                                                                  new_instance_id,
                                                                                  cloud_init_path);
}

void mp::BaseVirtualMachine::add_extra_interface_to_instance_cloud_init(
    const std::string& default_mac_addr,
    const NetworkInterface& extra_interface) const
{
    const std::filesystem::path cloud_init_path =
        std::filesystem::path{instance_dir.absolutePath().toStdString()} / cloud_init_file_name;

    MP_CLOUD_INIT_FILE_OPS.add_extra_interface_to_cloud_init(default_mac_addr,
                                                             extra_interface,
                                                             cloud_init_path);
}

std::string mp::BaseVirtualMachine::get_instance_id_from_the_cloud_init() const
{
    const std::filesystem::path cloud_init_path =
        std::filesystem::path{instance_dir.absolutePath().toStdString()} / cloud_init_file_name;

    return MP_CLOUD_INIT_FILE_OPS.get_instance_id_from_cloud_init(cloud_init_path);
}

void mp::BaseVirtualMachine::check_state_for_shutdown(ShutdownPolicy shutdown_policy) const
{
    // A mutex should already be locked by the caller here
    if (cached_state() == St::stopped || cached_state() == St::unavailable)
    {
        // TODO: format state directly
        throw VMStateIdempotentException{
            fmt::format("Ignoring shutdown since instance is {}.",
                        (cached_state() == St::unavailable) ? "unavailable" : "already stopped")};
    }

    if (shutdown_policy == ShutdownPolicy::Poweroff)
    {
        return;
    }

    if (cached_state() == St::suspended)
    {
        if (shutdown_policy == ShutdownPolicy::Halt)
        {
            throw VMStateIdempotentException{
                "Ignoring shutdown since instance is already suspended."};
        }
        else // else only can be ShutdownPolicy::Powerdown since ShutdownPolicy::Poweroff check was
             // preemptively done.
        {
            throw VMStateInvalidException{
                fmt::format("Cannot shut down suspended instance {}.", vm_name)};
        }
    }

    if (cached_state() == St::suspending)
    {
        throw VMStateInvalidException{
            fmt::format("Cannot shut down instance {} while suspending.", vm_name)};
    }

    if (cached_state() == St::starting || cached_state() == St::restarting)
    {
        throw VMStateInvalidException{
            fmt::format("Cannot shut down instance {} while starting.", vm_name)};
    }
}

bool mp::BaseVirtualMachine::set_available(bool available)
{
    std::unique_lock lock{state_mutex};
    // Ignore idempotent calls
    if (available == (cached_state() != St::unavailable))
        return false;

    if (available)
    {
        assert(cached_state() == St::unavailable);
        mpl::info(vm_name, "State changed from {} to {}", state, St::stopped);
        state = St::stopped;
        handle_state_update();
        return was_running;
    }

    was_running = cached_state() == St::running || cached_state() == St::starting ||
                  cached_state() == St::restarting;
    // Backends lock the state mutex in shutdown(), so it can only be taken afterwards
    lock.unlock();
    shutdown(ShutdownPolicy::Poweroff);
    lock.lock();

    set_state(St::unavailable);
    return false;
}

std::string mp::BaseVirtualMachine::ssh_exec(const std::string& cmd, bool whisper)
{
    auto proc = ssh_exec_process(cmd, whisper);
    return MP_UTILS.reap_ssh_process(*proc);
}

std::unique_ptr<mp::SSHProcess> mp::BaseVirtualMachine::ssh_exec_process(const std::string& cmd,
                                                                         bool whisper)
{
    std::unique_lock lock{state_mutex};

    std::optional<std::string> log_details = std::nullopt;
    bool reconnect = true;

    // Fail fast: a stale cached session would otherwise block until timeout
    if (!MP_UTILS.is_running(fetch_state()))
    {
        drop_ssh_session();
        throw SSHVMNotRunning{"SSH unavailable on instance {}: not running", vm_name};
    }

    while (true)
    {
        assert(reconnect && "we should have thrown otherwise");
        if ((!ssh_session || !ssh_session->is_connected()) && reconnect)
        {
            mpl::info(vm_name,
                      "SSH session disconnected{}",
                      log_details ? fmt::format(": {}", *log_details) : "");

            reconnect = false; // once only
            lock.unlock();
            renew_ssh_session();
            lock.lock();
        }

        try
        {
            return make_ssh_process(cmd, whisper);
        }
        catch (const SSHException& e)
        {
            assert(ssh_session);
            if (ssh_session->is_connected() || !reconnect)
                throw;

            log_details = e.what();
            continue; // disconnections are often only detected after attempted use
        }
    }

    mp::utils::UNREACHABLE("we should never reach here");
}

std::unique_ptr<mp::SSHProcess> mp::BaseVirtualMachine::make_ssh_process(const std::string& cmd,
                                                                         bool whisper)
{
    return ssh_session->exec(cmd, whisper);
}

int mp::BaseVirtualMachine::ssh_port()
{
    return default_ssh_port;
}

std::string mp::BaseVirtualMachine::ssh_hostname()
{
    return require_management_ipv4().as_string();
}

void mp::BaseVirtualMachine::renew_ssh_session()
{
    auto new_session = new_ssh_session();

    std::lock_guard lock{state_mutex};
    mpl::debug(vm_name, "{} SSH session", ssh_session ? "Renewing cached" : "Caching new");
    ssh_session = std::move(new_session);
}

std::unique_ptr<multipass::SSHSession> multipass::BaseVirtualMachine::new_ssh_session()
{
    {
        const std::unique_lock lock{state_mutex};
        if (!MP_UTILS.is_running(fetch_state())) // avoid wasting time
            throw SSHVMNotRunning{"SSH unavailable on instance {}: not running", vm_name};
    }

    mpl::trace(vm_name, "New SSH session");
    return std::make_unique<PlainSSHSession>(ssh_hostname(),
                                             ssh_port(),
                                             ssh_username(),
                                             key_provider);
}

bool multipass::BaseVirtualMachine::unplugged()
{
    auto st = fetch_state();
    return st == St::stopped;
}

void mp::BaseVirtualMachine::detect_aborted_start()
{
    std::lock_guard lock{state_mutex};
    if (unplugged())
    {
        shutdown_while_starting = true;
        state_wait.notify_all();

        std::string msg{"Instance shutdown during start"};
        bool error_occurred{!saved_error_msg.empty()};

        if (error_occurred)
        {
            msg += ": " + saved_error_msg;
            saved_error_msg.clear();
        }

        throw StartException(vm_name,
                             msg,
                             !error_occurred &&
                                 cloud_init_expects_shutdown(desc.cloud_init_iso, vm_name));
    }
}

mp::IPAddress mp::BaseVirtualMachine::require_management_ipv4()
{
    return management_ipv4()
        .or_else([]() -> std::optional<IPAddress> { throw IPUnavailableException{}; })
        .value();
}

void mp::BaseVirtualMachine::wait_until_ssh_up(std::chrono::milliseconds timeout)
{
    drop_ssh_session();
    mpl::debug(vm_name, "Waiting for SSH to be up");

    auto action = std::bind_front(&BaseVirtualMachine::try_to_ssh, this);
    auto timeout_action = std::bind_front(&BaseVirtualMachine::timeout_ssh, this);
    mpu::try_action_for(timeout_action, timeout, action);

    mpl::debug(vm_name, "Caching initial SSH session");
}

void mp::BaseVirtualMachine::wait_for_cloud_init(std::chrono::milliseconds timeout)
{
    auto action = [this] {
        detect_aborted_start();
        try
        {
            ssh_exec("[ -e /var/lib/cloud/instance/boot-finished ]");
            return mpu::TimeoutAction::done;
        }
        catch (const SSHVMNotRunning& e)
        {
            try_to_ssh();
            return mpu::TimeoutAction::retry;
        }
        catch (const SSHExecFailure& e)
        {
            return mpu::TimeoutAction::retry;
        }
        catch (const std::exception& e) // transitioning away from catching generic runtime errors
        {                               // TODO remove once we're confident this is an anomaly
            mpl::log_message(mpl::Level::warning, vm_name, e.what());
            return mpu::TimeoutAction::retry;
        }
    };

    auto on_timeout = [] {
        throw CloudInitTimeoutException("timed out waiting for initialization to complete");
    };
    mpu::try_action_for(on_timeout, timeout, action);
}

int mp::BaseVirtualMachine::get_num_cores() const
{
    return desc.num_cores;
}

mp::MemorySize mp::BaseVirtualMachine::get_mem_size() const
{
    return desc.mem_size;
}

mp::MemorySize mp::BaseVirtualMachine::get_disk_space() const
{
    return desc.disk_space;
}

int mp::BaseVirtualMachine::get_clone_count() const
{
    return desc.clone_count;
}

void mp::BaseVirtualMachine::increment_clone_count()
{
    ++desc.clone_count;
}

void mp::BaseVirtualMachine::set_deleted(bool deleted)
{
    desc.deleted = deleted;
}

void mp::BaseVirtualMachine::update_cpus(int num_cores)
{
    assert(num_cores > 0);
    mpl::debug(vm_name, "update_cpus() -> num_cores `{}`", num_cores);

    update_cpus_impl(num_cores);
    desc.num_cores = num_cores;
}

void mp::BaseVirtualMachine::resize_memory(const MemorySize& new_size)
{
    assert(new_size.in_bytes() > 0);
    mpl::debug(vm_name, "resize_memory() -> new_size `{}` MiB", new_size.in_megabytes());

    resize_memory_impl(new_size);
    desc.mem_size = new_size;
}

void mp::BaseVirtualMachine::resize_disk(const MemorySize& new_size, mp::UserMessages& messages)
{
    assert(new_size > desc.disk_space);
    mpl::debug(vm_name, "resize_disk() -> new_size `{}` MiB", new_size.in_megabytes());

    resize_disk_impl(new_size);
    desc.disk_space = new_size;

    if (is_core())
        messages.add_message(core_image_disk_resize_message());
}

void mp::BaseVirtualMachine::add_network_interface(const NetworkInterface& extra_interface)
{
    mpl::debug(vm_name,
               "add_network_interface() -> id `{}`, mac `{}`, auto mode `{}`",
               extra_interface.id,
               extra_interface.mac_address,
               extra_interface.auto_mode);

    add_network_interface_impl(extra_interface);
    add_extra_interface_to_instance_cloud_init(desc.default_mac_address, extra_interface);
    desc.extra_interfaces.push_back(extra_interface);
}

auto mp::BaseVirtualMachine::get_all_ipv4() -> std::vector<IPAddress>
{
    std::vector<IPAddress> all_ipv4;

    if (MP_UTILS.is_running(fetch_state()))
    {
        try
        {
            auto ip_a_output = QString::fromStdString(
                ssh_exec("ip -brief -family inet address show scope global", /* whisper = */ true));

            QRegularExpression ipv4_re{QStringLiteral("([\\d\\.]+)\\/\\d+\\s*(metric \\d+)?\\s*$"),
                                       QRegularExpression::MultilineOption};

            QRegularExpressionMatchIterator ip_it = ipv4_re.globalMatch(ip_a_output);

            while (ip_it.hasNext())
            {
                auto ip_match = ip_it.next();
                auto ip_str = ip_match.captured(1).toStdString();

                all_ipv4.push_back(IPAddress{ip_str});
            }
        }
        catch (const SSHException& e)
        {
            mpl::debug(vm_name, "Error getting extra IP addresses: {}", e.what());
        }
    }

    return all_ipv4;
}

auto mp::BaseVirtualMachine::view_snapshots(SnapshotPredicate predicate) const -> SnapshotVista
{
    const std::unique_lock lock{snapshot_mutex};

    SnapshotVista result{};
    for (const auto& [_, snapshot] : snapshots)
    {
        if (!predicate || predicate(*snapshot))
            result.push_back(snapshot);
    }

    return result;
}
std::shared_ptr<const mp::Snapshot> mp::BaseVirtualMachine::get_snapshot(
    const std::string& name) const
{
    const std::unique_lock lock{snapshot_mutex};
    try
    {
        return snapshots.at(name);
    }
    catch (const std::out_of_range&)
    {
        throw NoSuchSnapshotException{vm_name, name};
    }
}

std::shared_ptr<const mp::Snapshot> mp::BaseVirtualMachine::get_snapshot(int index) const
{
    const std::unique_lock lock{snapshot_mutex};

    auto index_matcher = [index](const auto& elem) { return elem.second->get_index() == index; };
    if (auto it = std::find_if(snapshots.begin(), snapshots.end(), index_matcher);
        it != snapshots.end())
        return it->second;

    throw std::runtime_error{fmt::format(
        "No snapshot with given index in instance; instance name: {}; snapshot index: {}",
        vm_name,
        index)};
}

std::shared_ptr<mp::Snapshot> mp::BaseVirtualMachine::get_snapshot(const std::string& name)
{
    return std::const_pointer_cast<Snapshot>(std::as_const(*this).get_snapshot(name));
}

std::shared_ptr<mp::Snapshot> mp::BaseVirtualMachine::get_snapshot(int index)
{
    return std::const_pointer_cast<Snapshot>(std::as_const(*this).get_snapshot(index));
}

void mp::BaseVirtualMachine::take_snapshot_rollback_helper(SnapshotMap::iterator it,
                                                           std::shared_ptr<Snapshot>& old_head,
                                                           int old_count)
{
    if (old_head != head_snapshot)
    {
        assert(it->second && "snapshot not created despite modified head");
        if (snapshot_count > old_count) // snapshot was captured
        {
            assert(snapshot_count - old_count == 1);
            --snapshot_count;

            mp::top_catch_all(vm_name, [it] { it->second->erase(); });
        }

        head_snapshot = std::move(old_head);
    }

    snapshots.erase(it);
}

auto mp::BaseVirtualMachine::make_take_snapshot_rollback(SnapshotMap::iterator it)
{
    return sg::make_scope_guard( // best effort to rollback
        [this, it = it, old_head = head_snapshot, old_count = snapshot_count]() mutable noexcept {
            take_snapshot_rollback_helper(it, old_head, old_count);
        });
}

std::shared_ptr<const mp::Snapshot> mp::BaseVirtualMachine::take_snapshot(
    const VMSpecs& specs,
    const std::string& snapshot_name,
    const std::string& comment)
{
    std::unique_lock lock{snapshot_mutex};
    assert_vm_stopped(state); // precondition

    auto sname = snapshot_name.empty() ? generate_snapshot_name() : snapshot_name;

    const auto [it, success] = snapshots.try_emplace(sname, nullptr);
    if (!success)
    {
        mpl::warn(vm_name, "Snapshot name taken: {}", sname);
        throw SnapshotNameTakenException{vm_name, sname};
    }

    auto rollback_on_failure = make_take_snapshot_rollback(it);

    auto snapshot_specs = specs;
    snapshot_specs.mounts = mounts.specs();

    // get instance id from cloud-init file and pass to make_specific_snapshot
    auto ret = head_snapshot = it->second = make_specific_snapshot(
        sname,
        comment,
        get_instance_id_from_the_cloud_init(),
        snapshot_specs,
        head_snapshot);
    ret->capture();

    ++snapshot_count;
    persist_generic_snapshot_info();

    rollback_on_failure.dismiss();
    log_latest_snapshot(std::move(lock));

    return ret;
}

bool mp::BaseVirtualMachine::updated_deleted_head(std::shared_ptr<Snapshot>& snapshot,
                                                  const Path& head_path)
{
    if (head_snapshot == snapshot)
    {
        head_snapshot = snapshot->get_parent();
        persist_head_snapshot_index(head_path);
        return true;
    }

    return false;
}

auto mp::BaseVirtualMachine::make_deleted_head_rollback(const Path& head_path,
                                                        const bool& wrote_head)
{
    return sg::make_scope_guard(
        [this, old_head = head_snapshot, &head_path, &wrote_head]() mutable noexcept {
            deleted_head_rollback_helper(head_path, wrote_head, old_head);
        });
}

void mp::BaseVirtualMachine::deleted_head_rollback_helper(const Path& head_path,
                                                          const bool& wrote_head,
                                                          std::shared_ptr<Snapshot>& old_head)
{
    if (head_snapshot != old_head)
    {
        head_snapshot = std::move(old_head);
        if (wrote_head)
            top_catch_all(vm_name, [this, &head_path] {
                MP_UTILS.make_file_with_content(head_path.toStdString(),
                                                std::to_string(head_snapshot->get_index()) + "\n",
                                                yes_overwrite);
            });
    }
}

auto mp::BaseVirtualMachine::make_parent_update_rollback(
    const std::shared_ptr<Snapshot>& deleted_parent,
    std::vector<Snapshot*>& updated_parents) const
{
    return sg::make_scope_guard([this, &updated_parents, deleted_parent]() noexcept {
        top_catch_all(vm_name, &update_parents_rollback_helper, deleted_parent, updated_parents);
    });
}

void mp::BaseVirtualMachine::delete_snapshot_helper(std::shared_ptr<Snapshot>& snapshot)
{
    // Update head if deleted
    auto wrote_head = false;
    auto head_path = derive_head_path(instance_dir);
    auto rollback_head = make_deleted_head_rollback(head_path, wrote_head);
    wrote_head = updated_deleted_head(snapshot, head_path);

    // Update children of deleted snapshot
    std::vector<Snapshot*> updated_parents{};
    updated_parents.reserve(snapshots.size());

    auto rollback_parent_updates = make_parent_update_rollback(snapshot, updated_parents);
    update_parents(snapshot, updated_parents);

    // Erase the snapshot with the backend and dismiss rollbacks on success
    snapshot->erase();
    rollback_parent_updates.dismiss();
    rollback_head.dismiss();
}

void mp::BaseVirtualMachine::update_parents(std::shared_ptr<Snapshot>& deleted_parent,
                                            std::vector<Snapshot*>& updated_parents)
{
    auto new_parent = deleted_parent->get_parent();
    for (auto& [ignore, other] : snapshots)
    {
        if (other->get_parent() == deleted_parent)
        {
            other->set_parent(new_parent);
            updated_parents.push_back(other.get());
        }
    }
}

template <typename NodeT>
auto mp::BaseVirtualMachine::make_reinsert_guard(NodeT& snapshot_node)
{
    return sg::make_scope_guard([this, &snapshot_node]() noexcept {
        top_catch_all(vm_name, [this, &snapshot_node] {
            const auto& current_name = snapshot_node.mapped()->get_name();
            if (auto& key = snapshot_node.key(); key != current_name)
                key = current_name; // best-effort rollback (this is very unlikely to fail)

            snapshots.insert(std::move(snapshot_node));
        });
    });
    ;
}

void mp::BaseVirtualMachine::rename_snapshot(const std::string& old_name,
                                             const std::string& new_name)
{
    if (old_name == new_name)
        return;

    const std::unique_lock lock{snapshot_mutex};

    auto old_it = snapshots.find(old_name);
    if (old_it == snapshots.end())
        throw NoSuchSnapshotException{vm_name, old_name};

    if (snapshots.contains(new_name))
        throw SnapshotNameTakenException{vm_name, new_name};

    auto snapshot_node = snapshots.extract(old_it);
    const auto reinsert_guard = make_reinsert_guard(
        snapshot_node); // we want this to execute both on failure & success

    snapshot_node.key() = new_name;
    snapshot_node.mapped()->set_name(new_name);
}

void mp::BaseVirtualMachine::delete_snapshot(const std::string& name)
{
    const std::unique_lock lock{snapshot_mutex};

    auto it = snapshots.find(name);
    if (it == snapshots.end())
        throw NoSuchSnapshotException{vm_name, name};

    auto snapshot = it->second;
    delete_snapshot_helper(snapshot);

    snapshots.erase(it); // doesn't throw
    mpl::debug(vm_name, "Snapshot deleted: {}", name);
}

void mp::BaseVirtualMachine::load_snapshots()
{
    const std::unique_lock lock{snapshot_mutex};

    auto snapshot_files = MP_FILEOPS.entryInfoList(instance_dir,
                                                   {QString{"*.%1"}.arg(snapshot_extension)},
                                                   QDir::Filter::Files | QDir::Filter::Readable,
                                                   QDir::SortFlag::Name);
    for (const auto& finfo : snapshot_files)
        load_snapshot(finfo.filePath());

    load_generic_snapshot_info();
}

std::vector<std::string> mp::BaseVirtualMachine::get_childrens_names(const Snapshot* parent) const
{
    std::vector<std::string> children;

    for (const auto& snapshot : view_snapshots())
        if (snapshot->get_parent().get() == parent)
            children.push_back(snapshot->get_name());

    return children;
}

void mp::BaseVirtualMachine::load_generic_snapshot_info()
{
    try
    {
        snapshot_count = std::stoi(trimmed_contents_of(instance_dir.filePath(count_filename)));

        auto head_index = std::stoi(trimmed_contents_of(instance_dir.filePath(head_filename)));
        head_snapshot = head_index ? get_snapshot(head_index) : nullptr;
    }
    catch (FileOpenFailedException&)
    {
        if (!snapshots.empty())
            throw;
    }
}

template <typename LockT>
void mp::BaseVirtualMachine::log_latest_snapshot(LockT lock) const
{
    auto num_snapshots = static_cast<int>(snapshots.size());
    auto parent_name = head_snapshot->get_parents_name();

    assert(num_snapshots <= snapshot_count && "can't have more snapshots than were ever taken");

    if (auto log_detail_lvl = mpl::Level::debug; log_detail_lvl <= mpl::get_logging_level())
    {
        auto name = head_snapshot->get_name();
        lock.unlock(); // unlock earlier

        mpl::log(log_detail_lvl,
                 vm_name,
                 R"(New snapshot: "{}"; Descendant of: "{}"; Total snapshots: {})",
                 name,
                 parent_name,
                 num_snapshots);
    }
}

void mp::BaseVirtualMachine::load_snapshot(const QString& filename)
{
    const auto snapshot = make_specific_snapshot(filename);
    const auto& name = snapshot->get_name();
    const auto [_, success] = snapshots.try_emplace(name, snapshot);

    if (!success)
    {
        mpl::warn(vm_name, "Snapshot name taken: {}", name);
        throw SnapshotNameTakenException{vm_name, name};
    }
}

auto mp::BaseVirtualMachine::make_common_file_rollback(const Path& file_path,
                                                       QFile& file,
                                                       const std::string& old_contents) const
{
    return sg::make_scope_guard(
        [this, &file_path, &file, old_contents, existed = file.exists()]() noexcept {
            common_file_rollback_helper(file_path, file, old_contents, existed);
        });
}

void mp::BaseVirtualMachine::common_file_rollback_helper(const Path& file_path,
                                                         QFile& file,
                                                         const std::string& old_contents,
                                                         bool existed) const
{
    // best effort, ignore returns
    if (!existed)
        file.remove();
    else
        top_catch_all(vm_name, [&file_path, &old_contents] {
            MP_UTILS.make_file_with_content(file_path.toStdString(), old_contents, yes_overwrite);
        });
}

void mp::BaseVirtualMachine::persist_generic_snapshot_info() const
{
    assert(head_snapshot);

    auto head_path = derive_head_path(instance_dir);
    auto count_path = instance_dir.filePath(count_filename);

    QFile head_file{head_path};
    auto head_file_rollback = make_common_file_rollback(
        head_path,
        head_file,
        std::to_string(head_snapshot->get_parents_index()) + "\n");
    persist_head_snapshot_index(head_path);

    QFile count_file{count_path};
    auto count_file_rollback = make_common_file_rollback(count_path,
                                                         count_file,
                                                         std::to_string(snapshot_count - 1) + "\n");
    MP_UTILS.make_file_with_content(count_path.toStdString(),
                                    std::to_string(snapshot_count) + "\n",
                                    yes_overwrite);

    count_file_rollback.dismiss();
    head_file_rollback.dismiss();
}

void mp::BaseVirtualMachine::persist_head_snapshot_index(const Path& head_path) const
{
    auto head_index = head_snapshot ? head_snapshot->get_index() : 0;
    MP_UTILS.make_file_with_content(head_path.toStdString(),
                                    std::to_string(head_index) + "\n",
                                    yes_overwrite);
}

std::string mp::BaseVirtualMachine::generate_snapshot_name() const
{
    return fmt::format("snapshot{}", snapshot_count + 1);
}

auto mp::BaseVirtualMachine::make_restore_rollback(const Path& head_path, VMSpecs& specs)
{
    return sg::make_scope_guard([this,
                                 &head_path,
                                 old_head = head_snapshot,
                                 old_specs = specs,
                                 &specs,
                                 old_desc = desc]() noexcept {
        top_catch_all(vm_name,
                      &BaseVirtualMachine::restore_rollback_helper,
                      this,
                      head_path,
                      old_head,
                      old_specs,
                      specs,
                      old_desc);
    });
}

void mp::BaseVirtualMachine::restore_rollback_helper(const Path& head_path,
                                                     const std::shared_ptr<Snapshot>& old_head,
                                                     const VMSpecs& old_specs,
                                                     VMSpecs& specs,
                                                     const VirtualMachineDescription& old_desc)
{
    // best effort only
    specs = old_specs;
    desc = old_desc;
    if (old_head != head_snapshot)
    {
        head_snapshot = old_head;
        persist_head_snapshot_index(head_path);
    }
}

void mp::BaseVirtualMachine::restore_snapshot(const std::string& name, VMSpecs& specs)
{
    const std::unique_lock lock{snapshot_mutex};

    auto snapshot = get_snapshot(name);

    assert_vm_stopped(cached_state());        // precondition
    assert_vm_stopped(snapshot->get_state()); // precondition

    const auto head_path = derive_head_path(instance_dir);
    auto rollback = make_restore_rollback(head_path, specs);

    specs.state = snapshot->get_state();
    specs.num_cores = snapshot->get_num_cores();
    specs.mem_size = snapshot->get_mem_size();
    specs.disk_space = snapshot->get_disk_space();
    const bool are_extra_interfaces_different = specs.extra_interfaces !=
                                                snapshot->get_extra_interfaces();
    specs.extra_interfaces = snapshot->get_extra_interfaces();
    specs.metadata = snapshot->get_metadata();

    if (head_snapshot != snapshot)
    {
        head_snapshot = snapshot;
        persist_head_snapshot_index(head_path);
    }

    snapshot->apply();

    if (are_extra_interfaces_different)
    {
        // here we can use default_mac_address of the current state because it is an immutable
        // variable.
        apply_extra_interfaces_and_instance_id_to_cloud_init(
            specs.default_mac_address,
            snapshot->get_extra_interfaces(),
            snapshot->get_cloud_init_instance_id());
    }

    rollback.dismiss();

    // Mounts are reported through the monitor, not written into specs
    mounts.replace(snapshot->get_mounts());
}

std::shared_ptr<mp::Snapshot> mp::BaseVirtualMachine::make_specific_snapshot(
    const std::string& /*snapshot_name*/,
    const std::string& /*comment*/,
    const std::string& /*instance_id*/,
    const VMSpecs& /*specs*/,
    std::shared_ptr<Snapshot> /*parent*/)
{
    throw NotImplementedOnThisBackendException{"snapshots"};
}

std::shared_ptr<mp::Snapshot> mp::BaseVirtualMachine::make_specific_snapshot(
    const QString& /*filename*/)
{
    throw NotImplementedOnThisBackendException{"snapshots"};
}

void mp::BaseVirtualMachine::drop_ssh_session()
{
    if (ssh_session)
    {
        mpl::debug(vm_name, "Dropping cached SSH session");
        ssh_session.reset();
    }
}

auto mp::BaseVirtualMachine::try_to_ssh() -> utils::TimeoutAction
{
    detect_aborted_start();
    refresh_start();
    try
    {
        ssh_and_cross_to_running();
        return utils::TimeoutAction::done;
    }
    catch (const SSHException& e)
    {
        return log_and_retry(e, this);
    }
    catch (const IPUnavailableException& e)
    {
        return log_and_retry(e, this);
    }
}

void mp::BaseVirtualMachine::ssh_and_cross_to_running()
{
    auto new_session = std::make_unique<PlainSSHSession>(ssh_hostname(),
                                                         ssh_port(),
                                                         ssh_username(),
                                                         key_provider);

    std::lock_guard lock{state_mutex};
    ssh_session = std::move(new_session);

    set_state(St::running);
}

void mp::BaseVirtualMachine::timeout_ssh()
{
    std::lock_guard lock{state_mutex};
    set_state(St::unknown);
    throw SSHTimeoutException("{}: timed out waiting for response", vm_name);
}

St mp::BaseVirtualMachine::fetch_state()
{
    // TODO: SSH healthcheck when running/starting/restarting/unknown to switch between unknown and
    // the other states

    // Update the state
    const auto backend_state = fetch_backend_state();
    if (!backend_state.has_value() ||
        backend_to_multipass_equivalence.at(backend_state.value()).contains(cached_state()))
        return state;
    set_state(backend_state.value());
    return state;
}

void mp::BaseVirtualMachine::set_running()
{
    std::lock_guard lock{state_mutex};
    set_state(St::running);
}

void mp::BaseVirtualMachine::set_delayed_shutdown()
{
    std::lock_guard lock{state_mutex};
    set_state(St::delayed_shutdown);
}

void mp::BaseVirtualMachine::set_state(St new_state)
{
    if (cached_state() == new_state)
        return;
    if (cached_state() == St::unavailable)
        return;
    mpl::info(vm_name, "State changed from {} to {}", state, new_state);
    state = new_state;
    handle_state_update();
}

void mp::BaseVirtualMachine::handle_state_update()
{
    monitor.persist_state_for(get_name(), cached_state());
}
