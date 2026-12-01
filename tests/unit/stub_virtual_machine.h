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

#include "stub_availability_zone.h"
#include "stub_mount_handler.h"
#include "stub_snapshot.h"
#include "temp_dir.h"

#include <multipass/ip_address.h>
#include <multipass/ssh/ssh_process.h>
#include <multipass/ssh/ssh_session.h>
#include <multipass/virtual_machine.h>

namespace multipass
{
namespace test
{
struct StubVirtualMachine final : public VirtualMachine
{
    StubVirtualMachine() : StubVirtualMachine{"stub"}
    {
    }

    explicit StubVirtualMachine(const std::string& name)
        : StubVirtualMachine{name, std::make_unique<TempDir>()}
    {
    }

    StubVirtualMachine(const std::string& name, std::unique_ptr<TempDir> tmp_dir)
        : VirtualMachine{}, name{name}, tmp_dir{std::move(tmp_dir)}
    {
    }

    void start() override
    {
    }

    void shutdown(ShutdownPolicy = ShutdownPolicy::Powerdown) override
    {
    }

    void suspend() override
    {
    }

    bool set_available(bool) override
    {
        return false;
    }

    State fetch_state() override
    {
        return state;
    }

    void set_running() override
    {
        state = State::running;
    }

    void set_delayed_shutdown() override
    {
        state = State::delayed_shutdown;
    }

    int ssh_port() override
    {
        return 42;
    }

    std::string ssh_hostname() override
    {
        return "localhost";
    }

    std::string ssh_username() const override
    {
        return "ubuntu";
    }

    std::optional<IPAddress> management_ipv4() override
    {
        return std::nullopt;
    }

    std::vector<IPAddress> get_all_ipv4() override
    {
        return {IPAddress{"192.168.2.123"}};
    }

    std::string ssh_exec(const std::string& /*cmd*/, bool /*whisper*/ = false) override
    {
        return {};
    }

    std::unique_ptr<SSHProcess> ssh_exec_process(const std::string& /*cmd*/,
                                                 bool /*whisper*/ = false) override
    {
        return nullptr;
    }

    [[nodiscard]] std::unique_ptr<SSHSession> new_ssh_session() override
    {
        return nullptr;
    }

    void wait_until_ssh_up(std::chrono::milliseconds) override
    {
    }

    void wait_for_cloud_init(std::chrono::milliseconds /*timeout*/) override
    {
    }

    int get_num_cores() const override
    {
        return 1;
    }

    MemorySize get_mem_size() const override
    {
        return MemorySize{};
    }

    MemorySize get_disk_space() const override
    {
        return MemorySize{};
    }

    int get_clone_count() const override
    {
        return 0;
    }

    void increment_clone_count() override
    {
    }

    void set_deleted(bool) override
    {
    }

    void update_cpus(int /*num_cores*/) override
    {
    }

    void resize_memory(const MemorySize&) override
    {
    }

    void resize_disk(const MemorySize&, UserMessages&) override
    {
    }

    void add_network_interface(const NetworkInterface&) override
    {
    }

    std::unique_ptr<MountHandler> make_native_mount_handler(const std::string&,
                                                            const VMMount&) override
    {
        return std::make_unique<StubMountHandler>();
    }

    VMMountMap get_mounts() const override
    {
        return {};
    }

    std::unordered_map<std::string, std::string> get_mount_errors() const override
    {
        return {};
    }

    void add_mount(const std::string&, const VMMount&, ServerVariant) override
    {
    }

    void remove_mount(const std::string&) override
    {
    }

    std::vector<std::pair<std::string, std::string>> remove_all_mounts() override
    {
        return {};
    }

    MountActivationResult activate_mounts(ServerVariant) override
    {
        return {};
    }

    void stop_mounts() override
    {
    }
    SnapshotVista view_snapshots(SnapshotPredicate) const override
    {
        return {};
    }

    int get_num_snapshots() const override
    {
        return 0;
    }

    std::shared_ptr<const Snapshot> get_head_snapshot() const override
    {
        return {};
    }

    std::shared_ptr<const Snapshot> get_snapshot(const std::string&) const override
    {
        return {};
    }

    std::shared_ptr<Snapshot> get_snapshot(const std::string&) override
    {
        return {};
    }

    std::shared_ptr<const Snapshot> get_snapshot(int) const override
    {
        return nullptr;
    }

    std::shared_ptr<Snapshot> get_snapshot(int) override
    {
        return nullptr;
    }

    std::shared_ptr<const Snapshot> take_snapshot(const VMSpecs&,
                                                  const std::string&,
                                                  const std::string&) override
    {
        return {};
    }

    void rename_snapshot(const std::string& /*old_name*/, const std::string& /*new_name*/) override
    {
    }

    void delete_snapshot(const std::string&) override
    {
    }

    void restore_snapshot(const std::string& /*name*/, VMSpecs& /*specs*/) override
    {
    }

    void load_snapshots() override
    {
    }

    std::vector<std::string> get_childrens_names(const Snapshot*) const override
    {
        return {};
    }

    int get_snapshot_count() const override
    {
        return 0;
    }

    QDir instance_directory() const noexcept override
    {
        return tmp_dir->path();
    }

    const std::string& get_name() const noexcept override
    {
        return name;
    }

    const AvailabilityZone& get_zone() const noexcept override
    {
        return zone;
    }

    StubSnapshot snapshot;
    std::string name;
    StubAvailabilityZone zone{};
    std::unique_ptr<TempDir> tmp_dir;

private:
    State state{State::stopped};
};
} // namespace test
} // namespace multipass
