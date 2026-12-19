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

#include "common.h"
#include "mock_ssh_process.h"
#include "mock_ssh_session.h"
#include "temp_dir.h"

#include <multipass/ip_address.h>
#include <multipass/memory_size.h>
#include <multipass/mount_handler.h>
#include <multipass/ssh/ssh_process.h>
#include <multipass/ssh/ssh_session.h>
#include <multipass/virtual_machine.h>
#include <shared/base_virtual_machine.h>

#include <concepts>
#include <memory>

using namespace testing;

namespace multipass::test
{
template <typename T = VirtualMachine>
    requires std::derived_from<T, VirtualMachine>
struct MockVirtualMachineT : public T
{
    template <typename... Args>
    explicit MockVirtualMachineT(Args&&... args)
        : MockVirtualMachineT{std::make_unique<TempDir>(), std::forward<Args>(args)...}
    {
    }

    explicit MockVirtualMachineT(
        std::unique_ptr<TempDir>&& tmp_dir,
        VirtualMachine::State initial_state = VirtualMachine::State::stopped)
        requires(std::same_as<VirtualMachine, T>)
        : tmp_dir{std::move(tmp_dir)}, state{initial_state}
    {
        setup_default_actions();
    }

    template <typename... Args>
        requires(!std::same_as<VirtualMachine, T>)
    explicit MockVirtualMachineT(std::unique_ptr<TempDir>&& tmp_dir, Args&&... args)
        : T{std::forward<Args>(args)..., tmp_dir->path()}, tmp_dir{std::move(tmp_dir)}
    {
        setup_default_actions();
    }

    void setup_default_actions()
    {
        ON_CALL(*this, get_name).WillByDefault(ReturnRefOfCopy(std::string{"mock-vm"}));
        if constexpr (std::same_as<VirtualMachine, T>)
        {
            ON_CALL(*this, fetch_state).WillByDefault([this] { return state; });
            ON_CALL(*this, set_running).WillByDefault([this] {
                state = VirtualMachine::State::running;
            });
            ON_CALL(*this, set_delayed_shutdown).WillByDefault([this] {
                state = VirtualMachine::State::delayed_shutdown;
            });
        }
        else
        {
            ON_CALL(*this, fetch_state)
                .WillByDefault(Return(multipass::VirtualMachine::State::stopped));
            ON_CALL(*this, set_running).WillByDefault([this] { T::set_running(); });
            ON_CALL(*this, set_delayed_shutdown).WillByDefault([this] {
                T::set_delayed_shutdown();
            });
            ON_CALL(*this, get_num_cores).WillByDefault([this] { return T::get_num_cores(); });
            ON_CALL(*this, get_mem_size).WillByDefault([this] { return T::get_mem_size(); });
            ON_CALL(*this, get_disk_space).WillByDefault([this] { return T::get_disk_space(); });
            ON_CALL(*this, get_clone_count).WillByDefault([this] { return T::get_clone_count(); });
            ON_CALL(*this, increment_clone_count).WillByDefault([this] {
                T::increment_clone_count();
            });
            ON_CALL(*this, set_deleted).WillByDefault([this](bool deleted) {
                T::set_deleted(deleted);
            });
            ON_CALL(*this, get_mounts).WillByDefault([this] { return T::get_mounts(); });
            ON_CALL(*this, get_mount_errors).WillByDefault([this] {
                return T::get_mount_errors();
            });
        }
        ON_CALL(*this, ssh_port).WillByDefault(Return(42));
        ON_CALL(*this, ssh_hostname()).WillByDefault(Return("localhost"));
        ON_CALL(*this, ssh_username).WillByDefault(Return("ubuntu"));
        ON_CALL(*this, management_ipv4).WillByDefault(Return(IPAddress{"0.0.0.0"}));
        ON_CALL(*this, get_all_ipv4).WillByDefault(Return(std::vector{IPAddress{"192.168.2.123"}}));
        ON_CALL(*this, instance_directory).WillByDefault(Return(this->tmp_dir->path()));
        ON_CALL(*this, ssh_exec_process).WillByDefault(std::make_unique<NiceMock<MockSSHProcess>>);
        ON_CALL(*this, new_ssh_session).WillByDefault(std::make_unique<NiceMock<MockSSHSession>>);
        if constexpr (!std::same_as<VirtualMachine, T>)
        {
            MP_DELEGATE_MOCK_CALLS_ON_BASE(*this, add_mount, T);
            MP_DELEGATE_MOCK_CALLS_ON_BASE(*this, remove_mount, T);
            MP_DELEGATE_MOCK_CALLS_ON_BASE(*this, remove_all_mounts, T);
            MP_DELEGATE_MOCK_CALLS_ON_BASE(*this, activate_mounts, T);
            MP_DELEGATE_MOCK_CALLS_ON_BASE(*this, stop_mounts, T);
        }
    }

    ~MockVirtualMachineT() override
    {
        // Handlers refer back to the instance, so they go while it is still whole
        if constexpr (std::derived_from<T, BaseVirtualMachine>)
            this->unload_mounts();
    }

    MOCK_METHOD(void, start, (), (override));
    MOCK_METHOD(void, shutdown, (VirtualMachine::ShutdownPolicy), (override));
    MOCK_METHOD(void, suspend, (), (override));
    MOCK_METHOD(bool, set_available, (bool), (override));
    MOCK_METHOD(VirtualMachine::State, fetch_state, (), (override));
    MOCK_METHOD(void, set_running, (), (override));
    MOCK_METHOD(void, set_delayed_shutdown, (), (override));
    MOCK_METHOD(int, ssh_port, (), (override));
    MOCK_METHOD(std::string, ssh_hostname, (), (override));
    MOCK_METHOD(std::string, ssh_username, (), (const, override));
    MOCK_METHOD(std::optional<IPAddress>, management_ipv4, (), (override));
    MOCK_METHOD(std::vector<IPAddress>, get_all_ipv4, (), (override));
    MOCK_METHOD(std::string, ssh_exec, (const std::string& cmd, bool whisper), (override));
    MOCK_METHOD(std::unique_ptr<SSHProcess>,
                ssh_exec_process,
                (const std::string& cmd, bool whisper),
                (override));
    MOCK_METHOD(std::unique_ptr<SSHSession>, new_ssh_session, (), (override));

    MOCK_METHOD(void, wait_until_ssh_up, (std::chrono::milliseconds), (override));
    MOCK_METHOD(void, wait_for_cloud_init, (std::chrono::milliseconds), (override));
    MOCK_METHOD(int, get_num_cores, (), (const, override));
    MOCK_METHOD(MemorySize, get_mem_size, (), (const, override));
    MOCK_METHOD(MemorySize, get_disk_space, (), (const, override));
    MOCK_METHOD(int, get_clone_count, (), (const, override));
    MOCK_METHOD(void, increment_clone_count, (), (override));
    MOCK_METHOD(void, set_deleted, (bool), (override));
    MOCK_METHOD(void, update_cpus, (int), (override));
    MOCK_METHOD(void, resize_memory, (const MemorySize&), (override));
    MOCK_METHOD(void, resize_disk, (const MemorySize&, UserMessages&), (override));
    MOCK_METHOD(void, add_network_interface, (const NetworkInterface&), (override));
    MOCK_METHOD(std::unique_ptr<MountHandler>,
                make_native_mount_handler,
                (const std::string&, const VMMount&),
                (override));
    MOCK_METHOD(VMMountMap, get_mounts, (), (const, override));
    MOCK_METHOD((std::unordered_map<std::string, std::string>),
                get_mount_errors,
                (),
                (const, override));
    MOCK_METHOD(void, add_mount, (const std::string&, const VMMount&, ServerVariant), (override));
    MOCK_METHOD(void, remove_mount, (const std::string&), (override));
    MOCK_METHOD((std::vector<std::pair<std::string, std::string>>),
                remove_all_mounts,
                (),
                (override));
    MOCK_METHOD(MountActivationResult, activate_mounts, (ServerVariant), (override));
    MOCK_METHOD(void, stop_mounts, (), (override));
    MOCK_METHOD(VirtualMachine::SnapshotVista,
                view_snapshots,
                (VirtualMachine::SnapshotPredicate),
                (const, override));
    MOCK_METHOD(int, get_num_snapshots, (), (const, override));
    MOCK_METHOD(std::shared_ptr<const Snapshot>, get_head_snapshot, (), (const, override));
    MOCK_METHOD(std::shared_ptr<const Snapshot>,
                get_snapshot,
                (const std::string&),
                (const, override));
    MOCK_METHOD(std::shared_ptr<const Snapshot>, get_snapshot, (int index), (const, override));
    MOCK_METHOD(std::shared_ptr<Snapshot>, get_snapshot, (const std::string&), (override));
    MOCK_METHOD(std::shared_ptr<Snapshot>, get_snapshot, (int index), (override));
    MOCK_METHOD(std::shared_ptr<const Snapshot>,
                take_snapshot,
                (const VMSpecs&, const std::string&, const std::string&),
                (override));
    MOCK_METHOD(void,
                rename_snapshot,
                (const std::string& old_name, const std::string& new_name),
                (override));
    MOCK_METHOD(void, delete_snapshot, (const std::string& name), (override));
    MOCK_METHOD(void, restore_snapshot, (const std::string&, VMSpecs&), (override));
    MOCK_METHOD(void, load_snapshots, (), (override));
    MOCK_METHOD(std::vector<std::string>,
                get_childrens_names,
                (const Snapshot*),
                (const, override));
    MOCK_METHOD(int, get_snapshot_count, (), (const, override));
    MOCK_METHOD(QDir, instance_directory, (), (const, noexcept, override));
    MOCK_METHOD(const std::string&, get_name, (), (const, noexcept, override));
    MOCK_METHOD(AvailabilityZone&, get_zone, (), (const, noexcept, override));

    std::string ssh_exec(const std::string& cmd)
    {
        return ssh_exec(cmd, false);
    }

    std::unique_ptr<SSHProcess> ssh_exec_process(const std::string& cmd)
    {
        return ssh_exec_process(cmd, false);
    }

    std::unique_ptr<TempDir> tmp_dir;

private:
    // Only used when mocking the plain VirtualMachine interface; backend mocks use their own state
    VirtualMachine::State state{VirtualMachine::State::stopped};
};

using MockVirtualMachine = MockVirtualMachineT<>;
} // namespace multipass::test
