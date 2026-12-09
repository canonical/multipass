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

#pragma once

#include <multipass/availability_zone.h>
#include <multipass/exceptions/not_implemented_on_this_backend_exception.h>
#include <multipass/exceptions/start_exception.h>
#include <multipass/ip_address.h>
#include <multipass/path.h>
#include <multipass/ssh/ssh_session.h>
#include <multipass/utils.h>
#include <multipass/virtual_machine.h>
#include <multipass/virtual_machine_description.h>

#include "virtual_machine_mounts.h"

#include <condition_variable>
#include <memory>
#include <mutex>
#include <optional>
#include <unordered_map>

namespace multipass
{
class SSHKeyProvider;
class VMStatusMonitor;

class BaseVirtualMachine : public VirtualMachine
{
public:
    BaseVirtualMachine(VirtualMachine::State state,
                       const std::string& vm_name,
                       const VirtualMachineDescription& vm_desc,
                       VMStatusMonitor& monitor,
                       const SSHKeyProvider& key_provider,
                       AvailabilityZone& zone,
                       const Path& instance_dir);
    BaseVirtualMachine(const std::string& vm_name,
                       const VirtualMachineDescription& vm_desc,
                       VMStatusMonitor& monitor,
                       const SSHKeyProvider& key_provider,
                       AvailabilityZone& zone,
                       const Path& instance_dir);
    ~BaseVirtualMachine() override;

    std::string ssh_exec(const std::string& cmd, bool whisper = false) override;
    std::unique_ptr<SSHProcess> ssh_exec_process(const std::string& cmd,
                                                 bool whisper = false) override;
    [[nodiscard]] std::unique_ptr<SSHSession> new_ssh_session() override;
    [[nodiscard]] int ssh_port() override;
    [[nodiscard]] std::string ssh_hostname() override;
    [[nodiscard]] std::string ssh_username() const override;

    bool set_available(bool available) override;

    void wait_until_ssh_up(std::chrono::milliseconds timeout) override;
    void wait_for_cloud_init(std::chrono::milliseconds timeout) override;

    [[nodiscard]] int get_num_cores() const override;
    [[nodiscard]] MemorySize get_mem_size() const override;
    [[nodiscard]] MemorySize get_disk_space() const override;
    [[nodiscard]] int get_clone_count() const override;
    void increment_clone_count() override;
    void set_deleted(bool deleted) override;
    void update_cpus(int num_cores) override;
    void resize_memory(const MemorySize& new_size) override;
    void resize_disk(const MemorySize& new_size, UserMessages& messages) override;
    [[nodiscard]] std::vector<IPAddress> get_all_ipv4() override;
    void add_network_interface(const NetworkInterface& extra_interface) override;
    std::unique_ptr<MountHandler> make_native_mount_handler(const std::string&,
                                                            const VMMount&) override
    {
        throw NotImplementedOnThisBackendException("native mounts");
    }
    [[nodiscard]] VMMountMap get_mounts() const override;
    [[nodiscard]] std::unordered_map<std::string, std::string> get_mount_errors() const override;

    void add_mount(const std::string& target, const VMMount& mount, ServerVariant server) override;
    void remove_mount(const std::string& target) override;
    std::vector<std::pair<std::string, std::string>> remove_all_mounts() override;
    MountActivationResult activate_mounts(ServerVariant server) override;
    void stop_mounts() override;

    [[nodiscard]] SnapshotVista view_snapshots(SnapshotPredicate predicate = {}) const override;
    int get_num_snapshots() const override;
    std::shared_ptr<const Snapshot> get_head_snapshot() const override;

    [[nodiscard]] std::shared_ptr<const Snapshot> get_snapshot(
        const std::string& name) const override;
    [[nodiscard]] std::shared_ptr<const Snapshot> get_snapshot(int index) const override;
    [[nodiscard]] std::shared_ptr<Snapshot> get_snapshot(const std::string& name) override;
    [[nodiscard]] std::shared_ptr<Snapshot> get_snapshot(int index) override;

    // TODO: the VM should know its directory, but that is true of everything in its VMDescription;
    // pulling that from derived classes is a big refactor
    std::shared_ptr<const Snapshot> take_snapshot(const VMSpecs& specs,
                                                  const std::string& snapshot_name,
                                                  const std::string& comment) override;
    void rename_snapshot(const std::string& old_name, const std::string& new_name) override;
    void delete_snapshot(const std::string& name) override;
    void restore_snapshot(const std::string& name, VMSpecs& specs) override;
    void load_snapshots() override;
    [[nodiscard]] std::vector<std::string> get_childrens_names(
        const Snapshot* parent) const override;
    int get_snapshot_count() const override;

    QDir instance_directory() const noexcept override;
    const std::string& get_name() const noexcept override;
    const AvailabilityZone& get_zone() const noexcept override;

    [[nodiscard]] State fetch_state() override;
    void set_running() override;
    void set_delayed_shutdown() override;

protected:
    virtual std::shared_ptr<Snapshot> make_specific_snapshot(const QString& filename);
    virtual std::shared_ptr<Snapshot> make_specific_snapshot(const std::string& snapshot_name,
                                                             const std::string& comment,
                                                             const std::string& instance_id,
                                                             const VMSpecs& specs,
                                                             std::shared_ptr<Snapshot> parent);

    virtual void drop_ssh_session(); // virtual to allow mocking

    // TODO@rewiressh make SSHSession mockable instead and use it in tests
    // TODO@rewiressh then, replace premock for SSH tests that become achievable with gmock
    virtual std::unique_ptr<SSHProcess> make_ssh_process(const std::string& cmd, bool whisper);

    virtual bool unplugged();

    [[nodiscard]] bool is_core() const;
    static std::string core_image_disk_resize_message();

    virtual void update_cpus_impl(int /*num_cores*/) {};
    virtual void resize_memory_impl(const MemorySize& /*new_size*/) {};
    virtual void resize_disk_impl(const MemorySize& new_size) = 0;
    virtual void add_network_interface_impl(const NetworkInterface& /*extra_interface*/) {};

    /**
     * Refresh the VM, if possible, when the startup appears stuck.
     *
     * This method does nothing by default. It is meant to give concrete implementations a chance to
     * perform some backend-specific action to increase the chance of a successful start.
     */
    virtual void refresh_start();

    void renew_ssh_session();
    void detect_aborted_start();
    void save_error_msg(std::string error) noexcept;
    IPAddress require_management_ipv4();

    virtual void add_extra_interface_to_instance_cloud_init(
        const std::string& default_mac_addr,
        const NetworkInterface& extra_interface) const;
    virtual void apply_extra_interfaces_and_instance_id_to_cloud_init(
        const std::string& default_mac_addr,
        const std::vector<NetworkInterface>& extra_interfaces,
        const std::string& new_instance_id) const;
    virtual std::string get_instance_id_from_the_cloud_init() const;

    void check_state_for_shutdown(ShutdownPolicy shutdown_policy) const;

    // Backend state fetching and conversion to VM::State
    [[nodiscard]] virtual std::optional<State> fetch_backend_state() = 0;
    // Direct fetch to avoid infinite recursion in fetch_state()
    State cached_state() const;
    void set_state(State state);
    virtual void handle_state_update();

    // Concrete backends call load_mounts() at the end of their constructors and unload_mounts()
    // at the start of their destructors, so mount handlers never outlive the full instance. They
    // last as long as it does, so a deleted instance keeps its mounts, stopped, until it is purged.
    // Backends whose handlers must attach before boot call prepare_mounts() prior to starting.
    void load_mounts();
    void prepare_mounts();
    void unload_mounts();

private:
    using SnapshotMap = std::unordered_map<std::string, std::shared_ptr<Snapshot>>;

    template <typename LockT>
    void log_latest_snapshot(LockT lock) const;

    void load_generic_snapshot_info();
    void load_snapshot(const QString& filename);

    auto make_take_snapshot_rollback(SnapshotMap::iterator it);
    void take_snapshot_rollback_helper(SnapshotMap::iterator it,
                                       std::shared_ptr<Snapshot>& old_head,
                                       int old_count);

    auto make_common_file_rollback(const Path& file_path,
                                   QFile& file,
                                   const std::string& old_contents) const;
    void common_file_rollback_helper(const Path& file_path,
                                     QFile& file,
                                     const std::string& old_contents,
                                     bool existed) const;

    void persist_generic_snapshot_info() const;
    void persist_head_snapshot_index(const Path& head_path) const;
    [[nodiscard]] std::string generate_snapshot_name() const;

    template <typename NodeT>
    auto make_reinsert_guard(NodeT& snapshot_node);

    auto make_restore_rollback(const Path& head_path, VMSpecs& specs);
    void restore_rollback_helper(const Path& head_path,
                                 const std::shared_ptr<Snapshot>& old_head,
                                 const VMSpecs& old_specs,
                                 VMSpecs& specs,
                                 const VirtualMachineDescription& old_desc);

    bool updated_deleted_head(std::shared_ptr<Snapshot>& snapshot, const Path& head_path);
    auto make_deleted_head_rollback(const Path& head_path, const bool& wrote_head);
    void deleted_head_rollback_helper(const Path& head_path,
                                      const bool& wrote_head,
                                      std::shared_ptr<Snapshot>& old_head);

    void update_parents(std::shared_ptr<Snapshot>& deleted_parent,
                        std::vector<Snapshot*>& updated_parents);
    auto make_parent_update_rollback(const std::shared_ptr<Snapshot>& deleted_parent,
                                     std::vector<Snapshot*>& updated_snapshot_paths) const;

    void delete_snapshot_helper(std::shared_ptr<Snapshot>& snapshot);

    utils::TimeoutAction try_to_ssh();
    void ssh_and_cross_to_running();
    void timeout_ssh();

    std::unique_ptr<MountHandler> make_mount_handler(const std::string& target,
                                                     const VMMount& mount);

protected:
    const std::string vm_name;
    VirtualMachineDescription desc;
    VMStatusMonitor& monitor;
    const SSHKeyProvider& key_provider;
    AvailabilityZone& zone;
    const QDir instance_dir;
    std::optional<IPAddress> management_ip;
    bool shutdown_while_starting = false;
    std::condition_variable state_wait;
    std::mutex state_mutex;

private:
    VirtualMachine::State state;
    std::string saved_error_msg = "";
    std::unique_ptr<SSHSession> ssh_session = nullptr;
    SnapshotMap snapshots;
    std::shared_ptr<Snapshot> head_snapshot = nullptr;
    int snapshot_count = 0; // tracks the number of snapshots ever taken (regardless of deletes)
    mutable std::recursive_mutex snapshot_mutex;
    bool was_running{false};
    VirtualMachineMounts mounts;
};

} // namespace multipass

inline int multipass::BaseVirtualMachine::get_num_snapshots() const
{
    const std::unique_lock lock{snapshot_mutex};
    return static_cast<int>(snapshots.size());
}

inline std::shared_ptr<const multipass::Snapshot>
multipass::BaseVirtualMachine::get_head_snapshot() const
{
    const std::unique_lock lock{snapshot_mutex};
    return head_snapshot;
}

inline int multipass::BaseVirtualMachine::get_snapshot_count() const
{
    const std::unique_lock lock{snapshot_mutex};
    return snapshot_count;
}

inline QDir multipass::BaseVirtualMachine::instance_directory() const noexcept
{
    return instance_dir;
}

inline const std::string& multipass::BaseVirtualMachine::get_name() const noexcept
{
    return vm_name;
}

inline std::string multipass::BaseVirtualMachine::ssh_username() const
{
    return desc.ssh_username;
}

inline const multipass::AvailabilityZone& multipass::BaseVirtualMachine::get_zone() const noexcept
{
    return zone;
}

inline void multipass::BaseVirtualMachine::save_error_msg(std::string error) noexcept
{
    saved_error_msg = std::move(error);
}

inline void multipass::BaseVirtualMachine::refresh_start()
{
    // nothing to do in the general case
}

inline bool multipass::BaseVirtualMachine::is_core() const
{
    return desc.image.original_release.contains("Core");
}

inline std::string multipass::BaseVirtualMachine::core_image_disk_resize_message()
{
    return std::string("Disk resized. To make the new space available on this Ubuntu Core "
                       "instance, use lsblk to find the /writable partition and run the "
                       "following commands:\n\n"
                       "        multipass exec <instance> -- sudo growpart /dev/<disk_device> "
                       "<partition_number>\n"
                       "        multipass exec <instance> -- sudo resize2fs "
                       "/dev/<disk_device><partition_number>\n\n"
                       "Check the resize status with the command below:\n\n"
                       "        multipass info <instance>\n");
}

inline multipass::VirtualMachine::State multipass::BaseVirtualMachine::cached_state() const
{
    return state;
}
