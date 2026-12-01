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

#include "disabled_copy_move.h"
#include "network_interface.h"
#include "server_variant.h"
#include "user_messages.h"
#include "vm_mount.h"

#include <QDir>
#include <fmt/format.h>

#include <cassert>
#include <chrono>
#include <functional>
#include <memory>
#include <string>
#include <utility>
#include <vector>

namespace multipass
{
class AvailabilityZone;
struct IPAddress;
class MemorySize;
class SSHProcess;
class SSHSession;
struct VMSpecs;
class MountHandler;
class Snapshot;

struct MountActivationResult
{
    std::vector<std::pair<std::string, std::string>> failed; // target and failure, kept inactive
    bool sshfs_missing = false; // activation stopped at a mount that needs sshfs in the guest
};

class VirtualMachine : private DisabledCopyMove
{
public:
    // TODO: Get rid of the VirtualMachine::State in favor of InstanceStatus
    enum class State
    {
        stopped = 0,
        // We used to have a separate "off" state. Preserve the numeric values of these states.
        starting = 2,
        restarting,
        running,
        delayed_shutdown,
        suspending,
        suspended,
        unknown,
        unavailable,
    };

    enum class ShutdownPolicy
    {
        Powerdown, // gracefully shut down the vm
        Poweroff,  // forcefully shut down the vm
        Halt // halt the vm to non-running state. More specifically. suspended and stopped state
             // will remain the same and running state will be shut down to stopped state
    };

    using UPtr = std::unique_ptr<VirtualMachine>;
    using ShPtr = std::shared_ptr<VirtualMachine>;

    virtual ~VirtualMachine() = default;
    virtual void start() = 0;
    virtual void shutdown(ShutdownPolicy shutdown_policy = ShutdownPolicy::Powerdown) = 0;
    virtual void suspend() = 0;
    virtual bool set_available(bool available) = 0;
    virtual State fetch_state() = 0;
    virtual void set_running() = 0;
    virtual void set_delayed_shutdown() = 0;
    [[nodiscard]] virtual int ssh_port() = 0;
    [[nodiscard]] virtual std::string ssh_hostname() = 0;
    [[nodiscard]] virtual std::string ssh_username() const = 0;
    virtual std::optional<IPAddress> management_ipv4() = 0;
    [[nodiscard]] virtual std::vector<IPAddress> get_all_ipv4() = 0;

    // careful: default param in virtual methods; be sure to keep the same value in all descendants
    virtual std::string ssh_exec(const std::string& cmd, bool whisper = false) = 0;
    virtual std::unique_ptr<SSHProcess> ssh_exec_process(const std::string& cmd,
                                                         bool whisper = false) = 0;

    [[nodiscard]] virtual std::unique_ptr<SSHSession> new_ssh_session() = 0;

    virtual void wait_until_ssh_up(std::chrono::milliseconds timeout) = 0;
    virtual void wait_for_cloud_init(std::chrono::milliseconds timeout) = 0;
    [[nodiscard]] virtual int get_num_cores() const = 0;
    [[nodiscard]] virtual MemorySize get_mem_size() const = 0;
    [[nodiscard]] virtual MemorySize get_disk_space() const = 0;
    [[nodiscard]] virtual int get_clone_count() const = 0;
    virtual void increment_clone_count() = 0;
    virtual void set_deleted(bool deleted) = 0;
    virtual void update_cpus(int num_cores) = 0;
    virtual void resize_memory(const MemorySize& new_size) = 0;
    virtual void resize_disk(const MemorySize& new_size, UserMessages& messages) = 0;
    virtual void add_network_interface(const NetworkInterface& extra_interface) = 0;
    virtual std::unique_ptr<MountHandler> make_native_mount_handler(const std::string& target,
                                                                    const VMMount& mount) = 0;
    [[nodiscard]] virtual VMMountMap get_mounts() const = 0;
    [[nodiscard]] virtual std::unordered_map<std::string, std::string> get_mount_errors() const = 0;

    // The instance owns its mounts and reports every change through
    // VMStatusMonitor::update_mounts_for.
    // Throws MountTargetInUseError, MountActivationError, SSHFSMissingError, or whatever creating
    // the mount handler throws. Nothing is added on failure.
    virtual void add_mount(const std::string& target,
                           const VMMount& mount,
                           ServerVariant server) = 0;
    // Throws MountNotFoundError or the deactivation failure, in which case the mount is kept.
    virtual void remove_mount(const std::string& target) = 0;
    // Returns the mounts that failed to deactivate, with their errors. Those are kept.
    virtual std::vector<std::pair<std::string, std::string>> remove_all_mounts() = 0;
    virtual MountActivationResult activate_mounts(ServerVariant server) = 0;
    virtual void stop_mounts() = 0;

    using SnapshotVista = std::vector<std::shared_ptr<const Snapshot>>; // using vista to avoid
                                                                        // confusion with C++ views
    using SnapshotPredicate = std::function<bool(const Snapshot&)>;
    [[nodiscard]] virtual SnapshotVista view_snapshots(SnapshotPredicate predicate = {}) const = 0;
    virtual int get_num_snapshots() const = 0;
    virtual std::shared_ptr<const Snapshot> get_head_snapshot() const = 0;

    [[nodiscard]] virtual std::shared_ptr<const Snapshot> get_snapshot(
        const std::string& name) const = 0;
    [[nodiscard]] virtual std::shared_ptr<const Snapshot> get_snapshot(int index) const = 0;
    [[nodiscard]] virtual std::shared_ptr<Snapshot> get_snapshot(const std::string& name) = 0;
    [[nodiscard]] virtual std::shared_ptr<Snapshot> get_snapshot(int index) = 0;

    virtual std::shared_ptr<const Snapshot> take_snapshot(const VMSpecs& specs,
                                                          const std::string& snapshot_name,
                                                          const std::string& comment) = 0;
    virtual void rename_snapshot(
        const std::string& old_name,
        const std::string& new_name) = 0; // only VM can avoid repeated names
    virtual void delete_snapshot(const std::string& name) = 0;
    virtual void restore_snapshot(const std::string& name, VMSpecs& specs) = 0;
    virtual void load_snapshots() = 0;
    [[nodiscard]] virtual std::vector<std::string> get_childrens_names(
        const Snapshot* parent) const = 0;
    virtual int get_snapshot_count() const = 0;

    virtual QDir instance_directory() const noexcept = 0;
    virtual const std::string& get_name() const noexcept = 0;
    virtual const AvailabilityZone& get_zone() const noexcept = 0;

protected:
    VirtualMachine() = default;
};
} // namespace multipass

template <>
struct fmt::formatter<multipass::VirtualMachine::State, char> : fmt::formatter<string_view>
{
    template <typename FormatContext>
    auto format(multipass::VirtualMachine::State state, FormatContext& ctx) const
    {
        std::string_view v = "(undefined)";
        switch (state)
        {
        case multipass::VirtualMachine::State::stopped:
            v = "stopped";
            break;
        case multipass::VirtualMachine::State::starting:
            v = "starting";
            break;
        case multipass::VirtualMachine::State::restarting:
            v = "restarting";
            break;
        case multipass::VirtualMachine::State::running:
            v = "running";
            break;
        case multipass::VirtualMachine::State::delayed_shutdown:
            v = "delayed_shutdown";
            break;
        case multipass::VirtualMachine::State::suspending:
            v = "suspending";
            break;
        case multipass::VirtualMachine::State::suspended:
            v = "suspended";
            break;
        case multipass::VirtualMachine::State::unknown:
            v = "unknown";
            break;
        case multipass::VirtualMachine::State::unavailable:
            v = "unavailable";
            break;
        default:
            assert(0 && "unhandled VM state");
            break;
        }

        return fmt::formatter<string_view>::format(v, ctx);
    }
};
