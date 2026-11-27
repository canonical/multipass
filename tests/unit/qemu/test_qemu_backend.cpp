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

#include "mock_qemu_platform.h"

#include "tests/unit/common.h"
#include "tests/unit/mock_cloud_init_file_ops.h"
#include "tests/unit/mock_environment_helpers.h"
#include "tests/unit/mock_logger.h"
#include "tests/unit/mock_platform.h"
#include "tests/unit/mock_process_factory.h"
#include "tests/unit/mock_snapshot.h"
#include "tests/unit/mock_status_monitor.h"
#include "tests/unit/mock_virtual_machine.h"
#include "tests/unit/path.h"
#include "tests/unit/stub_availability_zone.h"
#include "tests/unit/stub_availability_zone_manager.h"
#include "tests/unit/stub_process_factory.h"
#include "tests/unit/stub_ssh_key_provider.h"
#include "tests/unit/stub_status_monitor.h"
#include "tests/unit/temp_dir.h"
#include "tests/unit/temp_file.h"
#include "tests/unit/test_with_mocked_bin_path.h"

#include <src/platform/backends/qemu/qemu_virtual_machine.h>
#include <src/platform/backends/qemu/qemu_virtual_machine_factory.h>

#include <multipass/auto_join_thread.h>
#include <multipass/cloud_init_iso.h>
#include <multipass/exceptions/ip_unavailable_exception.h>
#include <multipass/exceptions/start_exception.h>
#include <multipass/exceptions/virtual_machine_state_exceptions.h>
#include <multipass/memory_size.h>
#include <multipass/platform.h>
#include <multipass/snapshot.h>
#include <multipass/virtual_machine.h>
#include <multipass/virtual_machine_description.h>
#include <multipass/vm_specs.h>

#include <QCoreApplication>
#include <QDir>
#include <QProcess>
#include <boost/json.hpp>

#include <cerrno>
#include <sys/wait.h>
#include <thread>

namespace mp = multipass;
namespace mpt = multipass::test;
using namespace testing;

namespace
{
// copied from QemuVirtualMachine implementation
constexpr auto suspend_tag = "suspend";
// we need a whitespace to terminate the tag column in the fake output of qemu-img
const QByteArray fake_snapshot_list_with_suspend_tag = QByteArray{suspend_tag} + " ";
// what a freshly started QEMU writes before any command: the QMP greeting, then the reply to
// our qmp_capabilities. -loadvm is processed before the main loop can dispatch commands, and
// QEMU drops QMP events until the handshake, so no RESUME event is ever seen here
const QByteArray fake_qmp_greeting_and_handshake =
    "{\"QMP\": {\"version\": {\"qemu\": {\"major\": 10, \"micro\": 0, \"minor\": 2}}}}\n"
    "{\"return\": {}}\n";

struct QemuVMWithSettableState : public mp::QemuVirtualMachine
{
    using mp::BaseVirtualMachine::saved_error_msg; // promote to public
    using mp::QemuVirtualMachine::QemuVirtualMachine;
    using mp::QemuVirtualMachine::qmp_resume_timeout; // promote to public
    using mp::QemuVirtualMachine::set_state;          // promote to public
};

// Wait until the child has exited: observable as a zombie (not yet reaped) or already reaped
// underneath us (e.g. by Qt's child machinery); either way the OS-level probe reports it dead.
bool child_has_exited(QProcess& process)
{
    for (int i = 0; i < 500; ++i)
    {
        siginfo_t info{};
        const auto ret = waitid(P_PID, process.processId(), &info, WEXITED | WNOHANG | WNOWAIT);
        const auto pid = static_cast<pid_t>(process.processId());
        if (ret == 0 ? info.si_pid == pid : errno == ECHILD)
            return true;

        std::this_thread::sleep_for(std::chrono::milliseconds(10)); // let the child exit
    }
    return false;
}
} // namespace

struct QemuBackend : public mpt::TestWithMockedBinPath
{
    QemuBackend()
    {
        EXPECT_CALL(*mock_qemu_platform, remove_resources_for(_)).WillRepeatedly(Return());
        EXPECT_CALL(*mock_qemu_platform, vm_platform_args(_)).WillRepeatedly(Return(QStringList()));
        EXPECT_CALL(*mock_qemu_platform, get_directory_name()).WillRepeatedly(Return(QString()));
    };

    mpt::TempFile dummy_image;
    mpt::TempFile dummy_cloud_init_iso;
    mp::VirtualMachineDescription default_description{.num_cores = 2,
                                                      .mem_size = mp::MemorySize{"3M"},
                                                      .disk_space = mp::MemorySize{}, // not used
                                                      .vm_name = "pied-piper-valley",
                                                      .zone = "zone1",
                                                      .default_mac_address = "",
                                                      .extra_interfaces = {},
                                                      .ssh_username = "",
                                                      .image = {.image_path = dummy_image.path(),
                                                                .id = "",
                                                                .original_release = "",
                                                                .current_release = "",
                                                                .release_date = "",
                                                                .os = "",
                                                                .aliases = {}},
                                                      .cloud_init_iso = dummy_cloud_init_iso.name(),
                                                      .metadata = {},
                                                      .state = {},
                                                      .clone_count = 0,
                                                      .deleted = false,
                                                      .mounts = {}};
    mpt::TempDir data_dir;
    mpt::TempDir instance_dir;
    const std::string tap_device{"tapfoo"};
    const QString bridge_name{"dummy-bridge"};
    const std::string subnet{"192.168.64"};
    mpt::StubSSHKeyProvider key_provider{};
    mpt::StubVMStatusMonitor stub_monitor{};
    mpt::StubAvailabilityZoneManager az_manager{};
    mpt::StubAvailabilityZone zone{};

    mpt::MockProcessFactory::Callback handle_external_process_calls =
        [](mpt::MockProcess* process) {
            // Have "qemu-img snapshot" return a string with the suspend tag in it
            if (process->program().contains("qemu-img") &&
                process->arguments().contains("snapshot"))
            {
                mp::ProcessState exit_state;
                exit_state.exit_code = 0;
                ON_CALL(*process, execute(_)).WillByDefault(Return(exit_state));
                ON_CALL(*process, read_all_standard_output())
                    .WillByDefault(Return(fake_snapshot_list_with_suspend_tag));
            }
            else if (process->program() == "iptables")
            {
                mp::ProcessState exit_state;
                exit_state.exit_code = 0;
                ON_CALL(*process, execute(_)).WillByDefault(Return(exit_state));
            }
            else if (process->program().contains("qemu-system-") &&
                     !process->arguments().contains(
                         "-dump-vmstate")) // the actual vm process, resumed from suspension
            {
                EXPECT_CALL(*process, start()).WillRepeatedly([process] {
                    emit process->state_changed(QProcess::Running);
                    emit process->started();
                });

                EXPECT_CALL(*process, write(_)).WillRepeatedly([process](const QByteArray& data) {
                    auto json = boost::json::parse(std::string_view(data));
                    if (value_to<std::string>(json.at("execute")) == "qmp_capabilities")
                    {
                        EXPECT_CALL(*process, read_all_standard_output())
                            .WillRepeatedly(Return(fake_qmp_greeting_and_handshake));
                        emit process->ready_read_standard_output();
                    }

                    return data.size();
                });
            }
        };

    static void handle_qemu_system(mpt::MockProcess* process)
    {
        if (process->program().contains("qemu-system"))
        {
            EXPECT_CALL(*process, start()).WillRepeatedly([process] {
                emit process->state_changed(QProcess::Running);
                emit process->started();
            });

            EXPECT_CALL(*process, wait_for_finished(_)).WillRepeatedly(Return(true));

            EXPECT_CALL(*process, write(_)).WillRepeatedly([process](const QByteArray& data) {
                auto json = boost::json::parse(std::string_view(data));
                auto execute = value_to<std::string>(json.at("execute"));

                if (execute == "system_powerdown")
                {
                    EXPECT_CALL(*process, wait_for_finished(_)).WillOnce([process](auto...) {
                        mp::ProcessState exit_state{.exit_code = 0, .error = std::nullopt};
                        emit process->finished(exit_state);
                        return true;
                    });
                }
                else if (execute == "human-monitor-command")
                {
                    auto args = json.at("arguments");
                    auto command_line = value_to<std::string>(args.at("command-line"));
                    if (command_line == "savevm suspend")
                    {
                        EXPECT_CALL(*process, read_all_standard_output())
                            .WillRepeatedly(Return("{\"timestamp\": {\"seconds\": 1541188919, "
                                                   "\"microseconds\": 838498}, \"event\": "
                                                   "\"RESUME\"}\n"));

                        EXPECT_CALL(*process, kill()).WillOnce([process] {
                            mp::ProcessState exit_state{
                                .exit_code = std::nullopt,
                                .error = mp::ProcessState::Error{QProcess::Crashed,
                                                                 QStringLiteral("")}};
                            emit process->error_occurred(QProcess::Crashed, "Crashed");
                            emit process->finished(exit_state);
                        });
                        emit process->ready_read_standard_output();
                    }
                }

                return data.size();
            });

            if (process->arguments().contains("-dump-vmstate"))
            {
                mp::ProcessState exit_state;
                exit_state.exit_code = 0;
                EXPECT_CALL(*process, execute(_)).WillOnce(Return(exit_state));
            }
        }
    };

    auto expected_qemu_img_path()
    {
        return QDir(QCoreApplication::applicationDirPath()).filePath("qemu-img");
    }
    auto expected_qemu_system_prefix()
    {
        return QDir(QCoreApplication::applicationDirPath()).filePath("qemu-system-");
    }

    mpt::MockLogger::Scope logger_scope{mpt::MockLogger::inject()};

    mpt::SetEnvScope env_scope{"DISABLE_APPARMOR", "1"};
    std::unique_ptr<mpt::MockProcessFactory::Scope> process_factory{
        mpt::MockProcessFactory::Inject()};

    std::unique_ptr<mpt::MockQemuPlatform> mock_qemu_platform{
        std::make_unique<mpt::MockQemuPlatform>()};

    std::unique_ptr<QemuVMWithSettableState> make_vm_with_settable_state(
        mp::VMStatusMonitor& monitor)
    {
        return std::make_unique<QemuVMWithSettableState>(default_description,
                                                         mock_qemu_platform.get(),
                                                         monitor,
                                                         key_provider,
                                                         zone,
                                                         instance_dir.path());
    }

    mpt::MockQemuPlatformFactory::GuardedMock qemu_platform_factory_attr{
        mpt::MockQemuPlatformFactory::inject<NiceMock>()};
    mpt::MockQemuPlatformFactory* mock_qemu_platform_factory{qemu_platform_factory_attr.first};
};

TEST_F(QemuBackend, createsInOffState)
{
    EXPECT_CALL(*mock_qemu_platform_factory, make_qemu_platform(_, _)).WillOnce([this](auto&&...) {
        return std::move(mock_qemu_platform);
    });

    mp::QemuVirtualMachineFactory backend{data_dir.path(), az_manager};

    auto machine = backend.create_virtual_machine(default_description, key_provider, stub_monitor);
    EXPECT_THAT(machine->fetch_state(), Eq(mp::VirtualMachine::State::stopped));
}

TEST_F(QemuBackend, machineInOffStateHandlesShutdown)
{
    EXPECT_CALL(*mock_qemu_platform_factory, make_qemu_platform(_, _)).WillOnce([this](auto&&...) {
        return std::move(mock_qemu_platform);
    });

    mp::QemuVirtualMachineFactory backend{data_dir.path(), az_manager};

    auto machine = backend.create_virtual_machine(default_description, key_provider, stub_monitor);
    EXPECT_THAT(machine->fetch_state(), Eq(mp::VirtualMachine::State::stopped));

    machine->shutdown();
    EXPECT_THAT(machine->fetch_state(), Eq(mp::VirtualMachine::State::stopped));
}

TEST_F(QemuBackend, machineStartShutdownSendsMonitoringEvents)
{
    EXPECT_CALL(*mock_qemu_platform_factory, make_qemu_platform(_, _)).WillOnce([this](auto&&...) {
        return std::move(mock_qemu_platform);
    });

    NiceMock<mpt::MockVMStatusMonitor> mock_monitor;
    mp::QemuVirtualMachineFactory backend{data_dir.path(), az_manager};

    process_factory->register_callback(handle_qemu_system);

    auto machine = backend.create_virtual_machine(default_description, key_provider, mock_monitor);

    EXPECT_CALL(mock_monitor, persist_state_for(_, _));
    EXPECT_CALL(mock_monitor, on_resume());
    machine->start();

    EXPECT_CALL(mock_monitor, persist_state_for(_, mp::VirtualMachine::State::running));
    machine->set_running();

    EXPECT_CALL(mock_monitor, persist_state_for(_, _));
    EXPECT_CALL(mock_monitor, on_shutdown());
    machine->shutdown();
}

TEST_F(QemuBackend, machineStartSuspendSendsMonitoringEvent)
{
    EXPECT_CALL(*mock_qemu_platform_factory, make_qemu_platform(_, _)).WillOnce([this](auto&&...) {
        return std::move(mock_qemu_platform);
    });

    NiceMock<mpt::MockVMStatusMonitor> mock_monitor;
    mp::QemuVirtualMachineFactory backend{data_dir.path(), az_manager};

    process_factory->register_callback(handle_qemu_system);

    auto machine = backend.create_virtual_machine(default_description, key_provider, mock_monitor);

    EXPECT_CALL(mock_monitor, persist_state_for(_, _));
    EXPECT_CALL(mock_monitor, on_resume());
    machine->start();

    EXPECT_CALL(mock_monitor, persist_state_for(_, mp::VirtualMachine::State::running));
    machine->set_running();

    EXPECT_CALL(mock_monitor, on_suspend());
    EXPECT_CALL(mock_monitor, persist_state_for(_, mp::VirtualMachine::State::suspending));
    EXPECT_CALL(mock_monitor, persist_state_for(_, mp::VirtualMachine::State::suspended));
    machine->suspend();
}

TEST_F(QemuBackend, destroyingRunningMachineSuspendsAndKeepsRunningState)
{
    EXPECT_CALL(*mock_qemu_platform_factory, make_qemu_platform(_, _)).WillOnce([this](auto&&...) {
        return std::move(mock_qemu_platform);
    });

    NiceMock<mpt::MockVMStatusMonitor> mock_monitor;
    mp::QemuVirtualMachineFactory backend{data_dir.path(), az_manager};

    process_factory->register_callback(handle_qemu_system);

    auto machine = backend.create_virtual_machine(default_description, key_provider, mock_monitor);

    EXPECT_CALL(mock_monitor, persist_state_for(_, _));
    EXPECT_CALL(mock_monitor, on_resume());
    machine->start();

    EXPECT_CALL(mock_monitor, persist_state_for(_, mp::VirtualMachine::State::running));
    machine->set_running();

    EXPECT_CALL(mock_monitor, on_suspend());
    EXPECT_CALL(mock_monitor, persist_state_for).Times(0);
    machine.reset();
}

TEST_F(QemuBackend, QMPErrorGetsLogged)
{
    EXPECT_CALL(*mock_qemu_platform_factory, make_qemu_platform(_, _)).WillOnce([this](auto&&...) {
        return std::move(mock_qemu_platform);
    });

    NiceMock<mpt::MockVMStatusMonitor> mock_monitor;
    mp::QemuVirtualMachineFactory backend{data_dir.path(), az_manager};

    process_factory->register_callback([this](mpt::MockProcess* process) {
        if (process->program().startsWith(
                expected_qemu_system_prefix())) // we only care about the actual vm process
        {
            EXPECT_CALL(*process, write(_)).WillRepeatedly([process](const QByteArray& data) {
                auto json = boost::json::parse(std::string_view(data));
                auto execute = value_to<std::string>(json.at("execute"));

                if (execute == "qmp_capabilities") // Use the qmp_capabilities process write to
                                                   // cause an error
                {
                    EXPECT_CALL(*process, read_all_standard_output())
                        .WillRepeatedly(Return("{\"error\": {\"desc\": \"some error\"}}\n"));
                    emit process->ready_read_standard_output();
                }

                return data.size();
            });
        }
    });

    auto machine = backend.create_virtual_machine(default_description, key_provider, mock_monitor);

    EXPECT_CALL(mock_monitor, persist_state_for(_, _));
    EXPECT_CALL(mock_monitor, on_resume());
    logger_scope.mock_logger->screen_logs(mpl::Level::error);
    logger_scope.mock_logger->expect_log(mpl::Level::error, "QMP error: some error");
    machine->start();
    EXPECT_CALL(mock_monitor, persist_state_for(_, mp::VirtualMachine::State::running));
    machine->set_running(); // Necessary to properly shutdown
}

TEST_F(QemuBackend, QMPHandlerIgnoresNonJsonLines)
{
    EXPECT_CALL(*mock_qemu_platform_factory, make_qemu_platform(_, _)).WillOnce([this](auto&&...) {
        return std::move(mock_qemu_platform);
    });

    NiceMock<mpt::MockVMStatusMonitor> mock_monitor;
    mp::QemuVirtualMachineFactory backend{data_dir.path(), az_manager};

    process_factory->register_callback([this](mpt::MockProcess* process) {
        if (process->program().startsWith(expected_qemu_system_prefix()))
        {
            EXPECT_CALL(*process, write(_)).WillRepeatedly([process](const QByteArray& data) {
                auto json = boost::json::parse(std::string_view(data));
                auto execute = value_to<std::string>(json.at("execute"));

                if (execute == "qmp_capabilities")
                {
                    EXPECT_CALL(*process, read_all_standard_output())
                        .WillRepeatedly(Return("Can't open directory /proc/device-tree/cpus/\n"
                                               "Can't open directory /proc/device-tree/cpus/\n"));
                    emit process->ready_read_standard_output();
                }

                return data.size();
            });
        }
    });

    auto machine = backend.create_virtual_machine(default_description, key_provider, mock_monitor);

    EXPECT_CALL(mock_monitor, persist_state_for(_, _));
    EXPECT_CALL(mock_monitor, on_resume());
    logger_scope.mock_logger->screen_logs(mpl::Level::error);

    machine->start();
    EXPECT_CALL(mock_monitor, persist_state_for(_, mp::VirtualMachine::State::running));
    machine->set_running();
}

TEST_F(QemuBackend, QMPHandlerProcessesInterleavedJson)
{
    EXPECT_CALL(*mock_qemu_platform_factory, make_qemu_platform(_, _)).WillOnce([this](auto&&...) {
        return std::move(mock_qemu_platform);
    });

    NiceMock<mpt::MockVMStatusMonitor> mock_monitor;
    mp::QemuVirtualMachineFactory backend{data_dir.path(), az_manager};

    process_factory->register_callback([this](mpt::MockProcess* process) {
        if (process->program().startsWith(expected_qemu_system_prefix()))
        {
            EXPECT_CALL(*process, write(_)).WillRepeatedly([process](const QByteArray& data) {
                auto json = boost::json::parse(std::string_view(data));
                auto execute = value_to<std::string>(json.at("execute"));

                if (execute == "qmp_capabilities")
                {
                    EXPECT_CALL(*process, read_all_standard_output())
                        .WillRepeatedly(Return("Can't open directory /proc/device-tree/cpus/\n"
                                               "{\"error\": {\"desc\": \"some error\"}}\n"
                                               "Can't open directory /proc/device-tree/cpus/\n"));
                    emit process->ready_read_standard_output();
                }

                return data.size();
            });
        }
    });

    auto machine = backend.create_virtual_machine(default_description, key_provider, mock_monitor);

    EXPECT_CALL(mock_monitor, persist_state_for(_, _));
    EXPECT_CALL(mock_monitor, on_resume());
    logger_scope.mock_logger->screen_logs(mpl::Level::error);
    logger_scope.mock_logger->expect_log(mpl::Level::error, "QMP error: some error");
    machine->start();
    EXPECT_CALL(mock_monitor, persist_state_for(_, mp::VirtualMachine::State::running));
    machine->set_running();
}

TEST_F(QemuBackend, throwsWhenShutdownWhileStarting)
{
    mpt::MockProcess* vmproc = nullptr;
    process_factory->register_callback([&vmproc](mpt::MockProcess* process) {
        if (process->program().contains("qemu-system-") &&
            !process->arguments().contains(
                "-dump-vmstate")) // we only care about the actual vm process
        {
            vmproc = process; // save this to control later
        }
    });

    EXPECT_CALL(*mock_qemu_platform_factory, make_qemu_platform(_, _)).WillOnce([this](auto&&...) {
        return std::move(mock_qemu_platform);
    });

    mp::QemuVirtualMachineFactory backend{data_dir.path(), az_manager};

    auto machine = backend.create_virtual_machine(default_description, key_provider, stub_monitor);

    machine->start();
    ASSERT_EQ(machine->fetch_state(), mp::VirtualMachine::State::starting);

    mp::AutoJoinThread thread{[&machine, &vmproc] {
        ON_CALL(*vmproc, running()).WillByDefault(Return(false));
        machine->shutdown(mp::VirtualMachine::ShutdownPolicy::Poweroff);
    }};

    using namespace std::chrono_literals;
    while (machine->fetch_state() != mp::VirtualMachine::State::stopped)
        std::this_thread::sleep_for(1ms);

    MP_EXPECT_THROW_THAT(machine->wait_for_cloud_init(1ms),
                         mp::StartException,
                         Property(&mp::StartException::name, Eq(machine->get_name())));
    EXPECT_EQ(machine->fetch_state(), mp::VirtualMachine::State::stopped);
}

TEST_F(QemuBackend, shutdownWhileStartingWithCloudInitPoweroffIsIntentional)
{
    mpt::MockProcess* vmproc = nullptr;
    process_factory->register_callback([&vmproc](mpt::MockProcess* process) {
        if (process->program().contains("qemu-system-") &&
            !process->arguments().contains(
                "-dump-vmstate")) // we only care about the actual vm process
        {
            vmproc = process; // save this to control later
        }
    });

    EXPECT_CALL(*mock_qemu_platform_factory, make_qemu_platform(_, _)).WillOnce([this](auto&&...) {
        return std::move(mock_qemu_platform);
    });

    // configure cloud-init to request an unconditional poweroff, which should make the resulting
    // StartException be flagged as intentional once BaseVirtualMachine detects the shutdown
    auto description = default_description;
    description.cloud_init_iso = QDir{instance_dir.path()}.filePath("cloud-init-config.iso");
    mp::CloudInitIso iso;
    iso["user-data"] = "power_state:\n  mode: poweroff\n";
    iso.write_to(description.cloud_init_iso.toStdString());

    mp::QemuVirtualMachineFactory backend{data_dir.path(), az_manager};

    auto machine = backend.create_virtual_machine(description, key_provider, stub_monitor);

    machine->start();
    ASSERT_EQ(machine->fetch_state(), mp::VirtualMachine::State::starting);

    mp::AutoJoinThread thread{[&machine, &vmproc] {
        ON_CALL(*vmproc, running()).WillByDefault(Return(false));
        machine->shutdown(mp::VirtualMachine::ShutdownPolicy::Poweroff);
    }};

    using namespace std::chrono_literals;
    while (machine->fetch_state() != mp::VirtualMachine::State::stopped)
        std::this_thread::sleep_for(1ms);

    MP_EXPECT_THROW_THAT(machine->wait_for_cloud_init(1ms),
                         mp::StartException,
                         AllOf(Property(&mp::StartException::name, Eq(machine->get_name())),
                               Property(&mp::StartException::was_intentional, IsTrue())));
}

TEST_F(QemuBackend, shutdownWhileStartingWithCloudInitPoweroffFalseConditionIsNotIntentional)
{
    mpt::MockProcess* vmproc = nullptr;
    process_factory->register_callback([&vmproc](mpt::MockProcess* process) {
        if (process->program().contains("qemu-system-") &&
            !process->arguments().contains(
                "-dump-vmstate")) // we only care about the actual vm process
        {
            vmproc = process; // save this to control later
        }
    });

    EXPECT_CALL(*mock_qemu_platform_factory, make_qemu_platform(_, _)).WillOnce([this](auto&&...) {
        return std::move(mock_qemu_platform);
    });

    // a poweroff guarded by a condition that evaluates to false means the shutdown was not
    // actually requested by cloud-init, so the resulting StartException must not be intentional
    auto description = default_description;
    description.cloud_init_iso = QDir{instance_dir.path()}.filePath("cloud-init-config.iso");
    mp::CloudInitIso iso;
    iso["user-data"] = "power_state:\n  mode: poweroff\n  condition: false\n";
    iso.write_to(description.cloud_init_iso.toStdString());

    mp::QemuVirtualMachineFactory backend{data_dir.path(), az_manager};

    auto machine = backend.create_virtual_machine(description, key_provider, stub_monitor);

    machine->start();
    ASSERT_EQ(machine->fetch_state(), mp::VirtualMachine::State::starting);

    mp::AutoJoinThread thread{[&machine, &vmproc] {
        ON_CALL(*vmproc, running()).WillByDefault(Return(false));
        machine->shutdown(mp::VirtualMachine::ShutdownPolicy::Poweroff);
    }};

    using namespace std::chrono_literals;
    while (machine->fetch_state() != mp::VirtualMachine::State::stopped)
        std::this_thread::sleep_for(1ms);

    MP_EXPECT_THROW_THAT(machine->wait_for_cloud_init(1ms),
                         mp::StartException,
                         AllOf(Property(&mp::StartException::name, Eq(machine->get_name())),
                               Property(&mp::StartException::was_intentional, IsFalse())));
}

TEST_F(QemuBackend, throwsOnShutdownTimeout)
{
    static const std::string sub_error_msg1{"The QEMU process did not finish within "};
    static const std::string sub_error_msg2{"seconds after being shutdown"};

    mpt::MockProcess* vmproc = nullptr;
    process_factory->register_callback([this, &vmproc](mpt::MockProcess* process) {
        if (process->program().startsWith(expected_qemu_system_prefix()) &&
            !process->arguments().contains(
                "-dump-vmstate")) // we only care about the actual vm process
        {
            vmproc = process; // save this to control later
        }
    });

    EXPECT_CALL(*mock_qemu_platform_factory, make_qemu_platform(_, _)).WillOnce([this](auto&&...) {
        return std::move(mock_qemu_platform);
    });

    mpt::StubVMStatusMonitor stub_monitor;
    mp::QemuVirtualMachineFactory backend{data_dir.path(), az_manager};

    auto machine = backend.create_virtual_machine(default_description, key_provider, stub_monitor);

    machine->start();

    ASSERT_TRUE(vmproc);
    EXPECT_CALL(*vmproc, wait_for_finished).WillOnce(Return(false)).WillRepeatedly(Return(true));
    EXPECT_CALL(*vmproc, running).WillOnce(Return(true)).WillRepeatedly(Return(false));

    machine->set_running();

    MP_EXPECT_THROW_THAT(
        machine->shutdown(),
        std::runtime_error,
        mpt::match_what(AllOf(HasSubstr(sub_error_msg1), HasSubstr(sub_error_msg2))));

    EXPECT_NE(machine->fetch_state(), mp::VirtualMachine::State::stopped);
}

TEST_F(QemuBackend, includesErrorWhenShutdownWhileStarting)
{
    constexpr auto error_msg = "failing spectacularly";
    mpt::MockProcess* vmproc = nullptr;
    process_factory->register_callback([this, &vmproc](mpt::MockProcess* process) {
        if (process->program().startsWith(expected_qemu_system_prefix()) &&
            !process->arguments().contains(
                "-dump-vmstate")) // we only care about the actual vm process
        {
            vmproc = process; // save this to control later
            EXPECT_CALL(*process, read_all_standard_error()).WillOnce(Return(error_msg));
        }
    });

    EXPECT_CALL(*mock_qemu_platform_factory, make_qemu_platform(_, _)).WillOnce([this](auto&&...) {
        return std::move(mock_qemu_platform);
    });

    mp::QemuVirtualMachineFactory backend{data_dir.path(), az_manager};

    auto machine = backend.create_virtual_machine(default_description, key_provider, stub_monitor);

    machine->start(); // we need this so that Process signals get connected to their handlers
    EXPECT_EQ(machine->fetch_state(), mp::VirtualMachine::State::starting);

    ASSERT_TRUE(vmproc);
    emit vmproc
        ->ready_read_standard_error(); // fake process standard error having something to read
    ON_CALL(*vmproc, running())
        .WillByDefault(Return(false)); /* simulate process not running anymore,
                                          to avoid blocking on destruction */

    mp::AutoJoinThread finishing_thread{[vmproc]() {
        mp::ProcessState exit_state;
        exit_state.exit_code = 1;
        emit vmproc->finished(exit_state); /* note that this waits on a condition variable that is
                                              unblocked by wait_for_cloud_init once it detects that
                                              the process what interrupted */
    }};

    using namespace std::chrono_literals;
    while (machine->fetch_state() != mp::VirtualMachine::State::stopped)
        std::this_thread::sleep_for(1ms);

    MP_EXPECT_THROW_THAT(
        machine->wait_for_cloud_init(1ms),
        mp::StartException,
        AllOf(Property(&mp::StartException::name, Eq(machine->get_name())),
              mpt::match_what(
                  AllOf(HasSubstr(error_msg), HasSubstr("shutdown"), HasSubstr("start")))));
}

TEST_F(QemuBackend, machineUnknownStateProperlyShutsDown)
{
    NiceMock<mpt::MockVMStatusMonitor> mock_monitor;
    process_factory->register_callback(handle_qemu_system);

    auto machine = make_vm_with_settable_state(mock_monitor);

    EXPECT_CALL(mock_monitor, persist_state_for(_, _));
    EXPECT_CALL(mock_monitor, on_resume());
    machine->start();

    EXPECT_CALL(mock_monitor, persist_state_for(_, mp::VirtualMachine::State::unknown));
    machine->set_state(mp::VirtualMachine::State::unknown);

    EXPECT_CALL(mock_monitor, persist_state_for(_, _));
    EXPECT_CALL(mock_monitor, on_shutdown());
    machine->shutdown();

    EXPECT_THAT(machine->fetch_state(), Eq(mp::VirtualMachine::State::stopped));
}

TEST_F(QemuBackend, suspendedStateNoForceShutdownThrows)
{
    const std::string sub_error_msg{"Cannot shut down suspended instance"};

    auto machine = make_vm_with_settable_state(stub_monitor);

    machine->set_state(mp::VirtualMachine::State::suspended);

    MP_EXPECT_THROW_THAT(machine->shutdown(),
                         mp::VMStateInvalidException,
                         mpt::match_what(HasSubstr(sub_error_msg)));

    EXPECT_EQ(machine->fetch_state(), mp::VirtualMachine::State::suspended);
}

TEST_F(QemuBackend, suspendingStateNoForceShutdownThrows)
{
    const std::string sub_error_msg1{"Cannot shut down instance"};
    const std::string sub_error_msg2{"while suspending."};

    auto machine = make_vm_with_settable_state(stub_monitor);

    machine->set_state(mp::VirtualMachine::State::suspending);

    MP_EXPECT_THROW_THAT(
        machine->shutdown(),
        mp::VMStateInvalidException,
        mpt::match_what(AllOf(HasSubstr(sub_error_msg1), HasSubstr(sub_error_msg2))));

    EXPECT_EQ(machine->fetch_state(), mp::VirtualMachine::State::suspending);
}

TEST_F(QemuBackend, startingStateNoForceShutdownThrows)
{
    const std::string sub_error_msg1{"Cannot shut down instance"};
    const std::string sub_error_msg2{"while starting."};

    auto machine = make_vm_with_settable_state(stub_monitor);

    machine->set_state(mp::VirtualMachine::State::starting);

    MP_EXPECT_THROW_THAT(
        machine->shutdown(),
        mp::VMStateInvalidException,
        mpt::match_what(AllOf(HasSubstr(sub_error_msg1), HasSubstr(sub_error_msg2))));

    EXPECT_EQ(machine->fetch_state(), mp::VirtualMachine::State::starting);
}

TEST_F(QemuBackend, forceShutdownKillsProcessAndLogs)
{
    mpt::MockProcess* vmproc = nullptr;
    process_factory->register_callback([this, &vmproc](mpt::MockProcess* process) {
        if (process->program().startsWith(expected_qemu_system_prefix()) &&
            !process->arguments().contains(
                "-dump-vmstate")) // we only care about the actual vm process
        {
            vmproc = process; // save this to control later
            EXPECT_CALL(*process, kill()).WillOnce([process] {
                mp::ProcessState exit_state{
                    .exit_code = std::nullopt,
                    .error = mp::ProcessState::Error{QProcess::Crashed,
                                                     QStringLiteral("Force stopped")}};
                emit process->error_occurred(QProcess::Crashed, "Killed");
                emit process->finished(exit_state);
            });
        }
    });

    EXPECT_CALL(*mock_qemu_platform_factory, make_qemu_platform(_, _)).WillOnce([this](auto&&...) {
        return std::move(mock_qemu_platform);
    });

    logger_scope.mock_logger->screen_logs(mpl::Level::info);
    logger_scope.mock_logger->expect_log(mpl::Level::info, "State changed", AnyNumber());
    logger_scope.mock_logger->expect_log(mpl::Level::info, "process program");
    logger_scope.mock_logger->expect_log(mpl::Level::info, "process arguments");
    logger_scope.mock_logger->expect_log(mpl::Level::info, "process started");
    logger_scope.mock_logger->expect_log(mpl::Level::info, "Forcing shutdown");
    logger_scope.mock_logger->expect_log(mpl::Level::info, "Killing process");
    logger_scope.mock_logger->expect_log(mpl::Level::info, "Killed");
    logger_scope.mock_logger->expect_log(mpl::Level::info, "Force stopped");

    mp::QemuVirtualMachineFactory backend{data_dir.path(), az_manager};

    auto machine = backend.create_virtual_machine(default_description, key_provider, stub_monitor);

    machine->start(); // we need this so that Process signals get connected to their handlers

    ASSERT_TRUE(vmproc);

    machine->set_running();

    machine->shutdown(mp::VirtualMachine::ShutdownPolicy::Poweroff); // force shutdown

    EXPECT_EQ(machine->fetch_state(), mp::VirtualMachine::State::stopped);
}

TEST_F(QemuBackend, forceShutdownNoProcessLogs)
{
    logger_scope.mock_logger->screen_logs(mpl::Level::debug);
    logger_scope.mock_logger->expect_log(mpl::Level::info, "State changed", AnyNumber());
    logger_scope.mock_logger->expect_log(mpl::Level::info, "Forcing shutdown");
    logger_scope.mock_logger->expect_log(mpl::Level::debug, "No process to kill");

    auto machine = make_vm_with_settable_state(stub_monitor);

    machine->set_state(mp::VirtualMachine::State::unknown);

    machine->shutdown(mp::VirtualMachine::ShutdownPolicy::Poweroff); // force shutdown

    EXPECT_EQ(machine->fetch_state(), mp::VirtualMachine::State::stopped);
}

TEST_F(QemuBackend, forceShutdownSuspendDeletesSuspendImageAndOffState)
{
    mpt::MockProcessFactory::Callback snapshot_list_suspend_tag_callback =
        [](mpt::MockProcess* process) {
            if (process->program().contains("qemu-img") &&
                process->arguments().contains("snapshot") && process->arguments().contains("-l"))
            {
                EXPECT_CALL(*process, read_all_standard_output())
                    .WillOnce(Return(fake_snapshot_list_with_suspend_tag));
            }
        };
    process_factory->register_callback(snapshot_list_suspend_tag_callback);

    logger_scope.mock_logger->screen_logs(mpl::Level::debug);
    logger_scope.mock_logger->expect_log(mpl::Level::info, "State changed", AnyNumber());
    logger_scope.mock_logger->expect_log(mpl::Level::info, "Forcing shutdown");
    logger_scope.mock_logger->expect_log(mpl::Level::debug, "No process to kill");
    logger_scope.mock_logger->expect_log(mpl::Level::info, "Deleting suspend image");

    const auto machine = make_vm_with_settable_state(stub_monitor);
    machine->set_state(mp::VirtualMachine::State::suspended);
    machine->shutdown(mp::VirtualMachine::ShutdownPolicy::Poweroff);

    EXPECT_EQ(machine->fetch_state(), mp::VirtualMachine::State::stopped);

    const std::vector<mpt::MockProcessFactory::ProcessInfo> processes = process_factory
                                                                            ->process_list();
    EXPECT_FALSE(processes.empty());
    EXPECT_TRUE(processes.back().command == expected_qemu_img_path() &&
                processes.back().arguments.contains("-d") &&
                processes.back().arguments.contains(suspend_tag));
}

TEST_F(QemuBackend, forceShutdownSuspendedStateButNoSuspensionSnapshotInImage)
{
    logger_scope.mock_logger->screen_logs(mpl::Level::debug);
    logger_scope.mock_logger->expect_log(mpl::Level::info, "State changed", AnyNumber());
    logger_scope.mock_logger->expect_log(mpl::Level::info, "Forcing shutdown");
    logger_scope.mock_logger->expect_log(mpl::Level::debug, "No process to kill");
    logger_scope.mock_logger->expect_log(
        mpl::Level::warning,
        "Image has no suspension snapshot, but the state is suspended");

    const auto machine = make_vm_with_settable_state(stub_monitor);
    machine->set_state(mp::VirtualMachine::State::suspended);
    machine->shutdown(mp::VirtualMachine::ShutdownPolicy::Poweroff);

    EXPECT_EQ(machine->fetch_state(), mp::VirtualMachine::State::stopped);
}

TEST_F(QemuBackend, forceShutdownRunningStateButWithSuspensionSnapshotInImage)
{
    EXPECT_CALL(*mock_qemu_platform_factory, make_qemu_platform(_, _)).WillOnce([this](auto&&...) {
        return std::move(mock_qemu_platform);
    });

    mpt::MockProcessFactory::Callback snapshot_list_suspend_tag_callback =
        [](mpt::MockProcess* process) {
            if (process->program().contains("qemu-img") &&
                process->arguments().contains("snapshot") && process->arguments().contains("-l"))
            {
                EXPECT_CALL(*process, read_all_standard_output())
                    .WillOnce(Return(fake_snapshot_list_with_suspend_tag));
            }
        };
    process_factory->register_callback(snapshot_list_suspend_tag_callback);

    logger_scope.mock_logger->screen_logs(mpl::Level::debug);
    logger_scope.mock_logger->expect_log(mpl::Level::info, "State changed", AnyNumber());
    logger_scope.mock_logger->expect_log(mpl::Level::info, "Forcing shutdown");
    logger_scope.mock_logger->expect_log(mpl::Level::debug, "No process to kill");
    logger_scope.mock_logger->expect_log(mpl::Level::info, "Deleting suspend image");
    logger_scope.mock_logger->expect_log(
        mpl::Level::warning,
        "Image has a suspension snapshot, but the state is running");

    mp::QemuVirtualMachineFactory backend{data_dir.path(), az_manager};

    const auto machine = backend.create_virtual_machine(default_description,
                                                        key_provider,
                                                        stub_monitor);
    machine->set_running();
    machine->shutdown(mp::VirtualMachine::ShutdownPolicy::Poweroff);

    EXPECT_EQ(machine->fetch_state(), mp::VirtualMachine::State::stopped);

    const std::vector<mpt::MockProcessFactory::ProcessInfo> processes = process_factory
                                                                            ->process_list();
    EXPECT_FALSE(processes.empty());
    EXPECT_TRUE(processes.back().command == expected_qemu_img_path() &&
                processes.back().arguments.contains("-d") &&
                processes.back().arguments.contains(suspend_tag));
}

TEST_F(QemuBackend, verifyDnsmasqQemuimgAndQemuProcessesCreated)
{
    EXPECT_CALL(*mock_qemu_platform_factory, make_qemu_platform(_, _)).WillOnce([this](auto&&...) {
        return std::move(mock_qemu_platform);
    });

    auto factory = mpt::StubProcessFactory::Inject();
    mp::QemuVirtualMachineFactory backend{data_dir.path(), az_manager};

    auto machine = backend.create_virtual_machine(default_description, key_provider, stub_monitor);
    machine->start();
    machine->set_running();

    auto processes = factory->process_list();
    EXPECT_TRUE(std::find_if(processes.cbegin(),
                             processes.cend(),
                             [this](const mpt::StubProcessFactory::ProcessInfo& process_info) {
                                 return process_info.command == expected_qemu_img_path();
                             }) != processes.cend());

    EXPECT_TRUE(std::find_if(processes.cbegin(),
                             processes.cend(),
                             [this](const mpt::StubProcessFactory::ProcessInfo& process_info) {
                                 return process_info.command.startsWith(
                                     expected_qemu_system_prefix());
                             }) != processes.cend());
}

TEST_F(QemuBackend, verifySomeCommonQemuArguments)
{
    EXPECT_CALL(*mock_qemu_platform_factory, make_qemu_platform(_, _)).WillOnce([this](auto&&...) {
        return std::move(mock_qemu_platform);
    });

    mpt::MockProcess* qemu = nullptr;
    process_factory->register_callback([this, &qemu](mpt::MockProcess* process) {
        if (process->program().startsWith(expected_qemu_system_prefix()) &&
            !process->arguments().contains(
                "-dump-vmstate")) // we only care about the actual vm process
        {
            qemu = process;
        }
    });

    mp::QemuVirtualMachineFactory backend{data_dir.path(), az_manager};

    auto machine = backend.create_virtual_machine(default_description, key_provider, stub_monitor);
    machine->start();
    machine->set_running();

    ASSERT_TRUE(qemu != nullptr);

    const auto qemu_args = qemu->arguments();
    EXPECT_TRUE(qemu_args.contains("-nographic"));
    EXPECT_TRUE(qemu_args.contains("-serial"));
    EXPECT_TRUE(qemu_args.contains("-qmp"));
    EXPECT_TRUE(qemu_args.contains("stdio"));
    EXPECT_TRUE(qemu_args.contains("-chardev"));
    EXPECT_TRUE(qemu_args.contains("null,id=char0"));
}

TEST_F(QemuBackend, verifyQemuArgumentsWhenResumingSuspendImage)
{
    EXPECT_CALL(*mock_qemu_platform_factory, make_qemu_platform(_, _)).WillOnce([this](auto&&...) {
        return std::move(mock_qemu_platform);
    });

    process_factory->register_callback(handle_external_process_calls);

    mp::QemuVirtualMachineFactory backend{data_dir.path(), az_manager};

    auto machine = backend.create_virtual_machine(default_description, key_provider, stub_monitor);
    machine->start();
    machine->set_running();

    auto processes = process_factory->process_list();
    auto qemu = std::find_if(processes.cbegin(),
                             processes.cend(),
                             [this](const mpt::MockProcessFactory::ProcessInfo& process_info) {
                                 return process_info.command.startsWith(
                                     expected_qemu_system_prefix());
                             });

    ASSERT_TRUE(qemu != processes.cend());
    EXPECT_TRUE(qemu->arguments.contains("-loadvm"));
    EXPECT_TRUE(qemu->arguments.contains(suspend_tag));
}

TEST_F(QemuBackend, verifyQemuArgumentsWhenResumingSuspendImageUsesMetadata)
{
    constexpr auto machine_type = "k0mPuT0R";

    EXPECT_CALL(*mock_qemu_platform_factory, make_qemu_platform(_, _)).WillOnce([this](auto&&...) {
        return std::move(mock_qemu_platform);
    });

    process_factory->register_callback(handle_external_process_calls);
    NiceMock<mpt::MockVMStatusMonitor> mock_monitor;

    EXPECT_CALL(mock_monitor, retrieve_metadata_for(_))
        .WillRepeatedly(Return(boost::json::object{{"machine_type", machine_type}}));

    mp::QemuVirtualMachineFactory backend{data_dir.path(), az_manager};

    auto machine = backend.create_virtual_machine(default_description, key_provider, mock_monitor);
    machine->start();
    machine->set_running();

    auto processes = process_factory->process_list();
    auto qemu = std::find_if(processes.cbegin(),
                             processes.cend(),
                             [this](const mpt::MockProcessFactory::ProcessInfo& process_info) {
                                 return process_info.command.startsWith(
                                     expected_qemu_system_prefix());
                             });

    ASSERT_TRUE(qemu != processes.cend());
    ASSERT_TRUE(qemu->command.startsWith(expected_qemu_system_prefix()));
    EXPECT_TRUE(qemu->arguments.contains("-machine"));
    EXPECT_TRUE(qemu->arguments.contains(machine_type));
}

TEST_F(QemuBackend, verifyQemuArgumentsFromMetadataAreUsed)
{
    EXPECT_CALL(*mock_qemu_platform_factory, make_qemu_platform(_, _)).WillOnce([this](auto&&...) {
        return std::move(mock_qemu_platform);
    });

    mpt::MockProcessFactory::Callback callback = [](mpt::MockProcess* process) {
        if (process->program().contains("qemu-img") && process->arguments().contains("snapshot"))
        {
            mp::ProcessState exit_state;
            exit_state.exit_code = 0;
            EXPECT_CALL(*process, execute(_)).WillOnce(Return(exit_state));
            EXPECT_CALL(*process, read_all_standard_output())
                .WillOnce(Return(fake_snapshot_list_with_suspend_tag));
        }
    };

    process_factory->register_callback(callback);
    NiceMock<mpt::MockVMStatusMonitor> mock_monitor;

    EXPECT_CALL(mock_monitor, retrieve_metadata_for(_))
        .WillRepeatedly(Return(boost::json::object{
            {"arguments", {"-hi_there", "-hows_it_going"}},
            {"mount_data", {{"mytag", {{"source", "src"}, {"arguments", {"-mount_arg"}}}}}}}));

    mp::QemuVirtualMachineFactory backend{data_dir.path(), az_manager};

    auto machine = backend.create_virtual_machine(default_description, key_provider, mock_monitor);
    machine->start();
    machine->set_running();

    auto processes = process_factory->process_list();
    auto qemu = std::find_if(processes.cbegin(),
                             processes.cend(),
                             [this](const mpt::MockProcessFactory::ProcessInfo& process_info) {
                                 return process_info.command.startsWith(
                                     expected_qemu_system_prefix());
                             });

    ASSERT_TRUE(qemu != processes.cend());
    EXPECT_TRUE(qemu->arguments.contains("-hi_there"));
    EXPECT_TRUE(qemu->arguments.contains("-hows_it_going"));
    EXPECT_TRUE(qemu->arguments.contains("-mount_arg"));
}

TEST_F(QemuBackend, returnsVersionString)
{
    EXPECT_CALL(*mock_qemu_platform_factory, make_qemu_platform(_, _)).WillOnce([this](auto&&...) {
        return std::move(mock_qemu_platform);
    });

    constexpr auto qemu_version_output =
        "QEMU emulator version 2.11.1(Debian 1:2.11+dfsg-1ubuntu7.15)\n"
        "Copyright (c) 2003-2017 Fabrice Bellard and the QEMU Project developers\n";

    mpt::MockProcessFactory::Callback callback = [](mpt::MockProcess* process) {
        if (process->program().contains("qemu-system-") &&
            process->arguments().contains("--version"))
        {
            mp::ProcessState exit_state;
            exit_state.exit_code = 0;
            EXPECT_CALL(*process, execute(_)).WillOnce(Return(exit_state));
            EXPECT_CALL(*process, read_all_standard_output()).WillOnce(Return(qemu_version_output));
        }
    };

    process_factory->register_callback(callback);

    mp::QemuVirtualMachineFactory backend{data_dir.path(), az_manager};

    EXPECT_EQ(backend.get_backend_version_string(), "qemu-2.11.1");
}

TEST_F(QemuBackend, returnsVersionStringWhenFailedParsing)
{
    EXPECT_CALL(*mock_qemu_platform_factory, make_qemu_platform(_, _)).WillOnce([this](auto&&...) {
        return std::move(mock_qemu_platform);
    });

    constexpr auto qemu_version_output = "Unparsable version string";

    mpt::MockProcessFactory::Callback callback = [](mpt::MockProcess* process) {
        if (process->program().contains("qemu-system-") &&
            process->arguments().contains("--version"))
        {
            mp::ProcessState exit_state;
            exit_state.exit_code = 0;
            EXPECT_CALL(*process, execute(_)).WillOnce(Return(exit_state));
            EXPECT_CALL(*process, read_all_standard_output())
                .WillRepeatedly(Return(qemu_version_output));
        }
    };

    process_factory->register_callback(callback);

    mp::QemuVirtualMachineFactory backend{data_dir.path(), az_manager};

    EXPECT_EQ(backend.get_backend_version_string(), "qemu-unknown");
}

TEST_F(QemuBackend, returnsVersionStringWhenErrored)
{
    EXPECT_CALL(*mock_qemu_platform_factory, make_qemu_platform(_, _)).WillOnce([this](auto&&...) {
        return std::move(mock_qemu_platform);
    });

    mpt::MockProcessFactory::Callback callback = [](mpt::MockProcess* process) {
        if (process->program().contains("qemu-system-") &&
            process->arguments().contains("--version"))
        {
            mp::ProcessState exit_state;
            exit_state.exit_code = 1;
            EXPECT_CALL(*process, execute(_)).WillOnce(Return(exit_state));
            EXPECT_CALL(*process, read_all_standard_output()).WillOnce(Return("Standard output\n"));
            EXPECT_CALL(*process, read_all_standard_error()).WillOnce(Return("Standard error\n"));
        }
    };

    process_factory->register_callback(callback);

    mp::QemuVirtualMachineFactory backend{data_dir.path(), az_manager};

    EXPECT_EQ(backend.get_backend_version_string(), "qemu-unknown");
}

TEST_F(QemuBackend, returnsVersionStringWhenExecFailed)
{
    EXPECT_CALL(*mock_qemu_platform_factory, make_qemu_platform(_, _)).WillOnce([this](auto&&...) {
        return std::move(mock_qemu_platform);
    });

    mpt::MockProcessFactory::Callback callback = [](mpt::MockProcess* process) {
        if (process->program().contains("qemu-system-") &&
            process->arguments().contains("--version"))
        {
            mp::ProcessState exit_state;
            exit_state.error = mp::ProcessState::Error{QProcess::Crashed, "Error message"};
            EXPECT_CALL(*process, execute(_)).WillOnce(Return(exit_state));
            EXPECT_CALL(*process, read_all_standard_output()).Times(0);
        }
    };

    process_factory->register_callback(callback);

    mp::QemuVirtualMachineFactory backend{data_dir.path(), az_manager};

    EXPECT_EQ(backend.get_backend_version_string(), "qemu-unknown");
}

TEST_F(QemuBackend, sshHostnameReturnsExpectedValue)
{
    const std::string expected_ip{"10.10.0.34"};
    NiceMock<mpt::MockQemuPlatform> mock_qemu_platform;

    ON_CALL(mock_qemu_platform, get_ip_for(_)).WillByDefault([&expected_ip](auto...) {
        return std::optional<mp::IPAddress>{expected_ip};
    });

    mp::QemuVirtualMachine machine{default_description,
                                   &mock_qemu_platform,
                                   stub_monitor,
                                   key_provider,
                                   zone,
                                   instance_dir.path()};
    machine.start();
    machine.set_running();

    EXPECT_EQ(machine.ssh_hostname(), expected_ip);
}

TEST_F(QemuBackend, getsManagementIp)
{
    const mp::IPAddress expected_ip{"10.10.0.35"};
    NiceMock<mpt::MockQemuPlatform> mock_qemu_platform;

    EXPECT_CALL(mock_qemu_platform, get_ip_for(_)).WillOnce(Return(expected_ip));

    mp::QemuVirtualMachine machine{default_description,
                                   &mock_qemu_platform,
                                   stub_monitor,
                                   key_provider,
                                   zone,
                                   instance_dir.path()};
    machine.start();
    machine.set_running();

    EXPECT_EQ(machine.management_ipv4(), expected_ip);
}

TEST_F(QemuBackend, failsToGetManagementIpIfDnsmasqDoesNotReturnAnIp)
{
    NiceMock<mpt::MockQemuPlatform> mock_qemu_platform;

    EXPECT_CALL(mock_qemu_platform, get_ip_for(_)).WillOnce(Return(std::nullopt));

    mp::QemuVirtualMachine machine{default_description,
                                   &mock_qemu_platform,
                                   stub_monitor,
                                   key_provider,
                                   zone,
                                   instance_dir.path()};
    machine.start();
    machine.set_running();

    EXPECT_EQ(machine.management_ipv4(), std::nullopt);
}

TEST_F(QemuBackend, sshHostnameThrowsImmediatelyWhenIPUnavailable)
{
    NiceMock<mpt::MockQemuPlatform> mock_qemu_platform;

    ON_CALL(mock_qemu_platform, get_ip_for(_)).WillByDefault([](auto&&...) {
        return std::nullopt;
    });

    mp::QemuVirtualMachine machine{default_description,
                                   &mock_qemu_platform,
                                   stub_monitor,
                                   key_provider,
                                   zone,
                                   instance_dir.path()};
    machine.start();
    machine.set_running();

    EXPECT_THROW((void)machine.ssh_hostname(), mp::IPUnavailableException);
    EXPECT_EQ(machine.fetch_state(), mp::VirtualMachine::State::running);
}

struct MockQemuVM : public mpt::MockVirtualMachineT<mp::QemuVirtualMachine>
{
    using mpt::MockVirtualMachineT<mp::QemuVirtualMachine>::MockVirtualMachineT;
    using mp::QemuVirtualMachine::make_specific_snapshot;

    MOCK_METHOD(void, drop_ssh_session, (), (override));
};

TEST_F(QemuBackend, dropsSSHSessionWhenStopping)
{
    NiceMock<MockQemuVM> machine{default_description,
                                 mock_qemu_platform.get(),
                                 stub_monitor,
                                 key_provider,
                                 zone};
    machine.set_running();

    EXPECT_CALL(machine, drop_ssh_session());

    MP_DELEGATE_MOCK_CALLS_ON_BASE(machine, shutdown, mp::QemuVirtualMachine);
    machine.shutdown(mp::VirtualMachine::ShutdownPolicy::Powerdown);
}

TEST_F(QemuBackend, createsQemuSnapshotsFromSpecs)
{
    MockQemuVM machine{default_description,
                       mock_qemu_platform.get(),
                       stub_monitor,
                       key_provider,
                       zone};

    auto snapshot_name = "elvis";
    auto snapshot_comment = "has left the building";
    auto instance_id = "vm1";

    const mp::VMSpecs specs{
        .num_cores = 2,
        .mem_size = mp::MemorySize{"3.21G"},
        .disk_space = mp::MemorySize{"4.32M"},
        .default_mac_address = "00:00:00:00:00:00",
        .extra_interfaces = {{.id = "eth18",
                              .mac_address = "18:18:18:18:18:18",
                              .auto_mode = true}},
        .ssh_username = "asdf",
        .state = mp::VirtualMachine::State::stopped,
        .mounts = {},
        .deleted = false,
        .metadata = {},
        .clone_count = 0,
        .zone = "zone1",
    };
    auto snapshot = machine.make_specific_snapshot(snapshot_name,
                                                   snapshot_comment,
                                                   instance_id,
                                                   specs,
                                                   nullptr);
    EXPECT_EQ(snapshot->get_name(), snapshot_name);
    EXPECT_EQ(snapshot->get_comment(), snapshot_comment);
    EXPECT_EQ(snapshot->get_num_cores(), specs.num_cores);
    EXPECT_EQ(snapshot->get_mem_size(), specs.mem_size);
    EXPECT_EQ(snapshot->get_disk_space(), specs.disk_space);
    EXPECT_EQ(snapshot->get_extra_interfaces(), specs.extra_interfaces);
    EXPECT_EQ(snapshot->get_state(), specs.state);
    EXPECT_EQ(snapshot->get_parent(), nullptr);
}

TEST_F(QemuBackend, createsQemuSnapshotsFromJsonFile)
{
    MockQemuVM machine{default_description,
                       mock_qemu_platform.get(),
                       stub_monitor,
                       key_provider,
                       zone};

    const auto parent = std::make_shared<mpt::MockSnapshot>();
    EXPECT_CALL(machine, get_snapshot(2)).WillOnce(Return(parent));
    const mpt::MockCloudInitFileOps::GuardedMock mock_cloud_init_file_ops_injection =
        mpt::MockCloudInitFileOps::inject<NiceMock>();
    EXPECT_CALL(*mock_cloud_init_file_ops_injection.first, get_instance_id_from_cloud_init(_))
        .Times(1);
    auto snapshot = machine.make_specific_snapshot(mpt::test_data_path_for("test_snapshot.json"));
    EXPECT_EQ(snapshot->get_name(), "snapshot3");
    EXPECT_EQ(snapshot->get_comment(), "A comment");
    EXPECT_EQ(snapshot->get_num_cores(), 1);
    EXPECT_EQ(snapshot->get_mem_size(), mp::MemorySize{"1G"});
    EXPECT_EQ(snapshot->get_disk_space(), mp::MemorySize{"5G"});
    EXPECT_EQ(snapshot->get_extra_interfaces(), std::vector<mp::NetworkInterface>{});
    EXPECT_EQ(snapshot->get_state(), mp::VirtualMachine::State::stopped);
    EXPECT_EQ(snapshot->get_parent(), parent);
}

TEST_F(QemuBackend, networksReturnsSupportedNetworks)
{
    ON_CALL(*mock_qemu_platform, is_network_supported(_)).WillByDefault(Return(true));

    EXPECT_CALL(*mock_qemu_platform_factory, make_qemu_platform(_, _)).WillOnce([this](auto&&...) {
        return std::move(mock_qemu_platform);
    });

    mp::QemuVirtualMachineFactory backend{data_dir.path(), az_manager};

    const std::map<std::string, mp::NetworkInterfaceInfo> networks{
        {"mpbr0", {.id = "mpbr0", .type = "bridge", .description = "gobbledygook"}},
        {"virbr0", {.id = "virbr0", .type = "bridge", .description = "gobbledygook"}},
        {"mpqemubr0", {.id = "mpqemubr0", .type = "bridge", .description = "gobbledygook"}},
        {"enxe4b97a832426",
         {.id = "enxe4b97a832426", .type = "ethernet", .description = "gobbledygook"}}};

    auto [mock_platform, guard] = mpt::MockPlatform::inject();
    EXPECT_CALL(*mock_platform, get_network_interfaces_info).WillOnce(Return(networks));

    auto supported_nets = backend.networks();
    EXPECT_EQ(supported_nets.size(), networks.size());
}

TEST_F(QemuBackend, removeResourcesForCallsQemuPlatform)
{
    bool remove_resources_called{false};
    const std::string test_name{"foo"};

    EXPECT_CALL(*mock_qemu_platform, remove_resources_for(_))
        .WillOnce([&remove_resources_called, &test_name](auto& name) {
            remove_resources_called = true;

            EXPECT_EQ(name, test_name);
        });

    EXPECT_CALL(*mock_qemu_platform_factory, make_qemu_platform(_, _)).WillOnce([this](auto&&...) {
        return std::move(mock_qemu_platform);
    });

    mp::QemuVirtualMachineFactory backend{data_dir.path(), az_manager};

    backend.remove_resources_for(test_name);

    EXPECT_TRUE(remove_resources_called);
}

TEST_F(QemuBackend, hypervisorHealthCheckCallsQemuPlatform)
{
    bool health_check_called{false};

    EXPECT_CALL(*mock_qemu_platform, platform_health_check()).WillOnce([&health_check_called] {
        health_check_called = true;
    });

    EXPECT_CALL(*mock_qemu_platform_factory, make_qemu_platform(_, _)).WillOnce([this](auto&&...) {
        return std::move(mock_qemu_platform);
    });

    mp::QemuVirtualMachineFactory backend{data_dir.path(), az_manager};

    backend.hypervisor_health_check();

    EXPECT_TRUE(health_check_called);
}

TEST_F(QemuBackend, getBackendDirectoryNameCallsQemuPlatform)
{
    bool get_directory_name_called{false};
    const QString backend_dir_name{"foo"};

    EXPECT_CALL(*mock_qemu_platform, get_directory_name())
        .Times(2)
        .WillRepeatedly([&get_directory_name_called, &backend_dir_name] {
            get_directory_name_called = true;

            return backend_dir_name;
        });

    EXPECT_CALL(*mock_qemu_platform_factory, make_qemu_platform(_, _)).WillOnce([this](auto&&...) {
        return std::move(mock_qemu_platform);
    });

    mp::QemuVirtualMachineFactory backend{data_dir.path(), az_manager};

    const auto dir_name = backend.get_backend_directory_name();

    EXPECT_EQ(dir_name, backend_dir_name);
    EXPECT_TRUE(get_directory_name_called);
}

TEST_F(QemuBackend, addNetworkInterface)
{
    EXPECT_CALL(*mock_qemu_platform_factory, make_qemu_platform(_, _)).WillOnce([this](auto&&...) {
        return std::move(mock_qemu_platform);
    });

    const auto [mock_cloud_init_file_ops, _] = mpt::MockCloudInitFileOps::inject();
    EXPECT_CALL(*mock_cloud_init_file_ops, add_extra_interface_to_cloud_init).Times(1);

    mp::QemuVirtualMachineFactory backend{data_dir.path(), az_manager};

    auto machine = backend.create_virtual_machine(default_description, key_provider, stub_monitor);
    EXPECT_NO_THROW(
        machine->add_network_interface({.id = "", .mac_address = "", .auto_mode = true}));
}

TEST_F(QemuBackend, createBridgeWithChecksWithQemuPlatform)
{
    EXPECT_CALL(*mock_qemu_platform_factory, make_qemu_platform(_, _)).WillOnce([this](auto&&...) {
        return std::move(mock_qemu_platform);
    });
    EXPECT_CALL(*mock_qemu_platform, needs_network_prep()).Times(1).WillRepeatedly(Return(true));

    mp::QemuVirtualMachineFactory backend{data_dir.path(), az_manager};

    std::vector<mp::NetworkInterface> extra_interfaces{
        {.id = "eth1", .mac_address = "52:54:00:00:00:00", .auto_mode = true}};
    EXPECT_NO_THROW(backend.prepare_networking(extra_interfaces));
}

TEST_F(QemuBackend, removeAllSnapshotsFromTheImage)
{
    EXPECT_CALL(*mock_qemu_platform_factory, make_qemu_platform(_, _)).WillOnce([this](auto&&...) {
        return std::move(mock_qemu_platform);
    });

    // The sole reason to register this callback is to make the extract_snapshot_tags function get a
    // non-empty snapshot list input, so we can cover the for loops
    mpt::MockProcessFactory::Callback snapshot_list_callback = [](mpt::MockProcess* process) {
        if (process->program().contains("qemu-img") && process->arguments().contains("snapshot") &&
            process->arguments().contains("-l"))
        {
            constexpr auto snapshot_list_output_stream =
                R"(Snapshot list:
            ID        TAG               VM SIZE                DATE     VM CLOCK     ICOUNT
            2         @s2               0 B     2024-06-11 23:22:59 00:00:00.000          0
            3         @s3               0 B     2024-06-12 12:30:37 00:00:00.000          0)";

            EXPECT_CALL(*process, read_all_standard_output())
                .WillOnce(Return(QByteArray{snapshot_list_output_stream}));
        }
    };

    process_factory->register_callback(snapshot_list_callback);
    mpt::StubVMStatusMonitor stub_monitor;
    mp::QemuVirtualMachineFactory backend{data_dir.path(), az_manager};

    const mp::QemuVirtualMachine machine{
        default_description,
        mock_qemu_platform.get(),
        stub_monitor,
        key_provider,
        zone,
        instance_dir.path(),
        true,
    };

    const std::vector<mpt::MockProcessFactory::ProcessInfo> processes = process_factory
                                                                            ->process_list();

    EXPECT_GE(processes.size(), 2);
    const auto lastProcessInfo = processes.back();
    const auto last2ndProcessInfo = processes[processes.size() - 2];

    EXPECT_TRUE(lastProcessInfo.command == expected_qemu_img_path() &&
                lastProcessInfo.arguments.contains("-d") &&
                lastProcessInfo.arguments.contains("@s3"));
    EXPECT_TRUE(last2ndProcessInfo.command == expected_qemu_img_path() &&
                last2ndProcessInfo.arguments.contains("-d") &&
                last2ndProcessInfo.arguments.contains("@s2"));
}

TEST_F(QemuBackend, cloneCopiesRelevantFiles)
{
    EXPECT_CALL(*mock_qemu_platform_factory, make_qemu_platform(_, _)).WillOnce([this](auto&&...) {
        return std::move(mock_qemu_platform);
    });

    mpt::StubVMStatusMonitor stub_monitor;
    mp::QemuVirtualMachineFactory backend{data_dir.path(), az_manager};
    const mpt::MockCloudInitFileOps::GuardedMock mock_cloud_init_file_ops_injection =
        mpt::MockCloudInitFileOps::inject<NiceMock>();
    EXPECT_CALL(*mock_cloud_init_file_ops_injection.first, update_identifiers(_, _, _, _)).Times(1);

    const QString instance_sub_dir = "vault/instances/";
    namespace fs = std::filesystem;
    const fs::path instances_dir{data_dir.filePath(instance_sub_dir).toStdString()};
    constexpr auto* src_vm_name = "dummy_src_name";
    constexpr auto* dest_vm_name = "dummy_dest_name";

    const fs::path src_vm_dir = instances_dir / src_vm_name;
    const fs::path dest_vm_dir = instances_dir / dest_vm_name;
    std::list<std::string> source_files{"dummy.img",
                                        "dummy.qcow2",
                                        "dummy.iso",
                                        "snapshot-count",
                                        "snapshot-head",
                                        "0001.snapshot.json"};

    std::unordered_set<std::string> expected_files{"dummy.img", "dummy.qcow2", "dummy.iso"};

    fs::create_directories(src_vm_dir);
    // create the files with the parent directory in place
    for (const auto& file : source_files)
    {
        std::ofstream(src_vm_dir / file);
    }

    mp::VMSpecs src_spec, dest_spec;
    src_spec.zone = dest_spec.zone = "zone1";
    EXPECT_TRUE(backend.clone_bare_vm(src_spec,
                                      dest_spec,
                                      src_vm_name,
                                      dest_vm_name,
                                      {},
                                      key_provider,
                                      stub_monitor));

    std::unordered_set<std::string> actual_files;
    for (const auto& file : fs::directory_iterator(dest_vm_dir))
    {
        if (fs::is_regular_file(file.status()))
        {
            actual_files.insert(file.path().filename().string());
        }
    }

    EXPECT_EQ(actual_files, expected_files);
}

TEST(QemuPlatform, baseQemuPlatformReturnsExpectedValues)
{
    mpt::MockQemuPlatform qemu_platform;
    mp::VirtualMachineDescription vm_desc;

    EXPECT_CALL(qemu_platform, vmstate_platform_args()).WillOnce([&qemu_platform] {
        return qemu_platform.QemuPlatform::vmstate_platform_args();
    });
    EXPECT_CALL(qemu_platform, get_directory_name()).WillOnce([&qemu_platform] {
        return qemu_platform.QemuPlatform::get_directory_name();
    });

    EXPECT_TRUE(qemu_platform.vmstate_platform_args().isEmpty());
    EXPECT_TRUE(qemu_platform.get_directory_name().isEmpty());
}

TEST_F(QemuBackend, qemuDeathDuringResumeWaitKeepsInstanceSuspended)
{
    NiceMock<mpt::MockVMStatusMonitor> mock_monitor;

    // The liveness probe must see a live QEMU when the wait starts; the child that has already
    // exited stands for the QEMU that dies while the wait is pumping its output
    QProcess live_process;
    live_process.start("mock_process", {"0", "hold"});
    ASSERT_TRUE(live_process.waitForStarted(5000));
    const auto live_pid = static_cast<qint64>(live_process.processId());

    QProcess dead_process;
    dead_process.start("mock_process", {"0"});
    ASSERT_TRUE(dead_process.waitForStarted(5000));
    ASSERT_TRUE(child_has_exited(dead_process));
    const auto dead_pid = static_cast<qint64>(dead_process.processId());

    mpt::MockProcess* qemu_process{nullptr};
    process_factory->register_callback(
        [this, &qemu_process, live_pid, dead_pid](mpt::MockProcess* process) {
            if (process->program().contains("qemu-system-") &&
                !process->arguments().contains(
                    "-dump-vmstate")) // we only care about the actual vm process
            {
                qemu_process = process;
                EXPECT_CALL(*process, start()).WillRepeatedly([process] {
                    emit process->state_changed(QProcess::Running);
                    emit process->started();
                });
                EXPECT_CALL(*process, process_id())
                    .WillOnce(Return(live_pid))
                    .WillRepeatedly(Return(dead_pid));

                // Qt delivers stderr and finished from inside waitForReadyRead when QEMU dies
                EXPECT_CALL(*process, wait_for_ready_read(_))
                    .WillOnce([process](auto...) {
                        EXPECT_CALL(*process, read_all_standard_error())
                            .WillOnce(Return("qemu-system-x86_64: Snapshot 'suspend' does not "
                                             "exist in one or more devices"))
                            .WillRepeatedly(Return(QByteArray{})); // drained by the handler
                        emit process->ready_read_standard_error(); // handler drains and saves it
                        mp::ProcessState exit_state;
                        exit_state.exit_code = 1;
                        emit process->finished(exit_state); // the resume wait owns the state
                        return false;
                    })
                    .WillRepeatedly(Return(false));
                // QProcess has already processed the death: nothing left to reap
                EXPECT_CALL(*process, running()).WillRepeatedly(Return(false));
                EXPECT_CALL(*process, process_state())
                    .WillRepeatedly(Return(mp::ProcessState{1, std::nullopt}));
                EXPECT_CALL(*process, wait_for_finished(_)).Times(0);
            }
            else
            {
                // Have the fake `qemu-img` report the suspend snapshot, so that the VM starts out
                // suspended
                handle_external_process_calls(process);
            }
        });

    auto machine = make_vm_with_settable_state(mock_monitor);
    ASSERT_EQ(machine->fetch_state(), mp::VirtualMachine::State::suspended);

    EXPECT_CALL(mock_monitor, on_resume());
    EXPECT_CALL(mock_monitor, persist_state_for(_, _)).Times(AnyNumber());
    EXPECT_CALL(mock_monitor, persist_state_for(_, mp::VirtualMachine::State::stopped)).Times(0);
    EXPECT_CALL(mock_monitor, on_shutdown()).Times(0);
    logger_scope.mock_logger->screen_logs(mpl::Level::error);
    logger_scope.mock_logger->expect_log(
        mpl::Level::error,
        "Qemu quit unexpectedly with exit code 1 while resuming from a suspended state");

    MP_EXPECT_THROW_THAT(machine->start(),
                         mp::StartException,
                         AllOf(Property(&mp::StartException::name, Eq(machine->get_name())),
                               mpt::match_what(HasSubstr("Snapshot 'suspend' does not exist"))));

    // the instance stays suspended: the snapshot is kept for recovery and nothing shut it down
    EXPECT_EQ(machine->fetch_state(), mp::VirtualMachine::State::suspended);

    const auto processes = process_factory->process_list();
    EXPECT_TRUE(std::none_of(processes.cbegin(), processes.cend(), [](const auto& info) {
        return info.command.contains("qemu-img") && info.arguments.contains("-d") &&
               info.arguments.contains(suspend_tag);
    }));

    live_process.kill();
    ASSERT_TRUE(live_process.waitForFinished(5000));
    dead_process.waitForFinished(5000); // let QProcess reap the child normally afterwards
}

TEST_F(QemuBackend, qemuDeathAlongsideTheHandshakeFailsTheStart)
{
    NiceMock<mpt::MockVMStatusMonitor> mock_monitor;

    // The liveness probe must see a live QEMU when the wait starts; the child that has already
    // exited stands for the QEMU that dies during the very pump that delivers the handshake
    QProcess live_process;
    live_process.start("mock_process", {"0", "hold"});
    ASSERT_TRUE(live_process.waitForStarted(5000));
    const auto live_pid = static_cast<qint64>(live_process.processId());

    QProcess dead_process;
    dead_process.start("mock_process", {"0"});
    ASSERT_TRUE(dead_process.waitForStarted(5000));
    ASSERT_TRUE(child_has_exited(dead_process));
    const auto dead_pid = static_cast<qint64>(dead_process.processId());

    process_factory->register_callback([this, live_pid, dead_pid](mpt::MockProcess* process) {
        if (process->program().contains("qemu-system-") &&
            !process->arguments().contains(
                "-dump-vmstate")) // we only care about the actual vm process
        {
            EXPECT_CALL(*process, start()).WillRepeatedly([process] {
                emit process->state_changed(QProcess::Running);
                emit process->started();
            });
            // alive for the first probe; dead once the pump has delivered everything
            EXPECT_CALL(*process, process_id())
                .WillOnce(Return(live_pid))
                .WillRepeatedly(Return(dead_pid));

            // Qt delivers the handshake reply, stderr and finished from within the same
            // wait_for_ready_read: the finished handler defers to the resume wait
            EXPECT_CALL(*process, wait_for_ready_read(_))
                .WillOnce([process](auto...) {
                    EXPECT_CALL(*process, read_all_standard_output())
                        .WillOnce(Return(fake_qmp_greeting_and_handshake));
                    emit process->ready_read_standard_output(); // completes the handshake
                    EXPECT_CALL(*process, read_all_standard_error())
                        .WillOnce(Return("qemu-system-x86_64: Snapshot 'suspend' does not "
                                         "exist in one or more devices"))
                        .WillRepeatedly(Return(QByteArray{})); // drained by the handler
                    emit process->ready_read_standard_error(); // handler drains and saves it
                    mp::ProcessState exit_state;
                    exit_state.exit_code = 1;
                    emit process->finished(exit_state); // the resume wait owns the state
                    return true;
                })
                .WillRepeatedly(Return(false));
            // QProcess has already processed the death: nothing left to reap
            EXPECT_CALL(*process, running()).WillRepeatedly(Return(false));
            EXPECT_CALL(*process, process_state())
                .WillRepeatedly(Return(mp::ProcessState{1, std::nullopt}));
            EXPECT_CALL(*process, wait_for_finished(_)).Times(0);
        }
        else
        {
            // Have the fake `qemu-img` report the suspend snapshot, so that the VM starts out
            // suspended
            handle_external_process_calls(process);
        }
    });

    auto machine = make_vm_with_settable_state(mock_monitor);
    ASSERT_EQ(machine->fetch_state(), mp::VirtualMachine::State::suspended);

    EXPECT_CALL(mock_monitor, on_resume());
    EXPECT_CALL(mock_monitor, persist_state_for(_, _)).Times(AnyNumber());
    EXPECT_CALL(mock_monitor, persist_state_for(_, mp::VirtualMachine::State::stopped)).Times(0);
    EXPECT_CALL(mock_monitor, on_shutdown()).Times(0);
    logger_scope.mock_logger->screen_logs(mpl::Level::error);
    logger_scope.mock_logger->expect_log(
        mpl::Level::error,
        "Qemu quit unexpectedly with exit code 1 while resuming from a suspended state");

    MP_EXPECT_THROW_THAT(machine->start(),
                         mp::StartException,
                         AllOf(Property(&mp::StartException::name, Eq(machine->get_name())),
                               mpt::match_what(HasSubstr("Snapshot 'suspend' does not exist"))));

    // the instance stays suspended: the snapshot is kept for recovery and nothing shut it down
    EXPECT_EQ(machine->fetch_state(), mp::VirtualMachine::State::suspended);

    const auto processes = process_factory->process_list();
    EXPECT_TRUE(std::none_of(processes.cbegin(), processes.cend(), [](const auto& info) {
        return info.command.contains("qemu-img") && info.arguments.contains("-d") &&
               info.arguments.contains(suspend_tag);
    }));

    live_process.kill();
    ASSERT_TRUE(live_process.waitForFinished(5000));
    dead_process.waitForFinished(5000); // let QProcess reap the child normally afterwards
}

TEST_F(QemuBackend, qemuDeathDuringTheStartWaitFailsTheResume)
{
    NiceMock<mpt::MockVMStatusMonitor> mock_monitor;

    // A real child that exits immediately: the QEMU that dies while wait_for_started() is still
    // pumping events, right after a successful exec
    QProcess dead_process;
    dead_process.start("mock_process", {"0"});
    ASSERT_TRUE(dead_process.waitForStarted(5000));
    ASSERT_TRUE(child_has_exited(dead_process));
    const auto dead_pid = static_cast<qint64>(dead_process.processId());

    process_factory->register_callback([this, dead_pid](mpt::MockProcess* process) {
        if (process->program().contains("qemu-system-") &&
            !process->arguments().contains(
                "-dump-vmstate")) // we only care about the actual vm process
        {
            EXPECT_CALL(*process, start()).WillRepeatedly([process] {
                emit process->state_changed(QProcess::Running);
                emit process->started();
            });
            EXPECT_CALL(*process, process_id()).WillRepeatedly(Return(dead_pid));
            // QEMU dies while the start is still being waited for: the finished signal arrives
            // inline, before start() has written the QMP handshake
            EXPECT_CALL(*process, wait_for_started(_)).WillOnce([process](auto...) {
                EXPECT_CALL(*process, read_all_standard_error())
                    .WillOnce(Return("qemu-system-x86_64: cannot set up guest memory 'pc.ram': "
                                     "Cannot allocate memory"))
                    .WillRepeatedly(Return(QByteArray{})); // drained by the handler
                emit process->ready_read_standard_error(); // the handler saves the stderr
                mp::ProcessState exit_state;
                exit_state.exit_code = 1;
                emit process->finished(exit_state); // suppressed by the in-flight guard
                return true;
            });
            // the death is surfaced by the resume wait's probe, before any reply is waited for
            EXPECT_CALL(*process, wait_for_ready_read(_)).Times(0);
            // QProcess has already processed the death: nothing left to reap
            EXPECT_CALL(*process, running()).WillRepeatedly(Return(false));
            EXPECT_CALL(*process, process_state())
                .WillRepeatedly(Return(mp::ProcessState{1, std::nullopt}));
            EXPECT_CALL(*process, wait_for_finished(_)).Times(0);
        }
        else
        {
            // Have the fake `qemu-img` report the suspend snapshot, so that the VM starts out
            // suspended
            handle_external_process_calls(process);
        }
    });

    auto machine = make_vm_with_settable_state(mock_monitor);
    ASSERT_EQ(machine->fetch_state(), mp::VirtualMachine::State::suspended);

    EXPECT_CALL(mock_monitor, on_resume());
    EXPECT_CALL(mock_monitor, persist_state_for(_, _)).Times(AnyNumber());
    EXPECT_CALL(mock_monitor, persist_state_for(_, mp::VirtualMachine::State::stopped)).Times(0);
    EXPECT_CALL(mock_monitor, on_shutdown()).Times(0);
    logger_scope.mock_logger->screen_logs(mpl::Level::error);
    logger_scope.mock_logger->expect_log(
        mpl::Level::error,
        "Qemu quit unexpectedly with exit code 1 while resuming from a suspended state");

    MP_EXPECT_THROW_THAT(machine->start(),
                         mp::StartException,
                         AllOf(Property(&mp::StartException::name, Eq(machine->get_name())),
                               mpt::match_what(HasSubstr("cannot set up guest memory 'pc.ram'"))));

    // the instance stays suspended: the snapshot is kept for recovery and nothing shut it down
    EXPECT_EQ(machine->fetch_state(), mp::VirtualMachine::State::suspended);

    const auto processes = process_factory->process_list();
    EXPECT_TRUE(std::none_of(processes.cbegin(), processes.cend(), [](const auto& info) {
        return info.command.contains("qemu-img") && info.arguments.contains("-d") &&
               info.arguments.contains(suspend_tag);
    }));

    dead_process.waitForFinished(5000); // let QProcess reap the child normally afterwards
}

TEST_F(QemuBackend, startReturnsPromptlyWhenResumeHandshakeCompletes)
{
    NiceMock<mpt::MockVMStatusMonitor> mock_monitor;
    process_factory->register_callback(handle_external_process_calls);

    auto machine = make_vm_with_settable_state(mock_monitor);
    ASSERT_EQ(machine->fetch_state(), mp::VirtualMachine::State::suspended);

    EXPECT_CALL(mock_monitor, on_resume());
    logger_scope.mock_logger->screen_logs(mpl::Level::error);
    logger_scope.mock_logger->expect_log(mpl::Level::error,
                                         "Qemu quit unexpectedly",
                                         testing::Exactly(0));
    logger_scope.mock_logger->expect_log(mpl::Level::info,
                                         "Timed out waiting for QMP to confirm the resume",
                                         testing::Exactly(0));

    const auto began = std::chrono::steady_clock::now();
    machine->start(); // the handshake confirms the resume; no wait for a QEMU-dropped RESUME
    EXPECT_LT(std::chrono::steady_clock::now() - began, std::chrono::seconds{2});

    EXPECT_EQ(machine->fetch_state(), mp::VirtualMachine::State::starting);
    EXPECT_CALL(mock_monitor, persist_state_for(_, mp::VirtualMachine::State::running));
    machine->set_running(); // the usual flow proceeds afterwards
}

TEST_F(QemuBackend, finishedIsHandledAfterSuccessfulResume)
{
    NiceMock<mpt::MockVMStatusMonitor> mock_monitor;

    mpt::MockProcess* qemu_process{nullptr};
    process_factory->register_callback([this, &qemu_process](mpt::MockProcess* process) {
        handle_external_process_calls(process); // the resumed-from-snapshot flow
        if (process->program().contains("qemu-system-") &&
            !process->arguments().contains(
                "-dump-vmstate"))   // we only care about the actual vm process
            qemu_process = process; // kept to deliver a later finished signal
    });

    auto machine = make_vm_with_settable_state(mock_monitor);
    ASSERT_EQ(machine->fetch_state(), mp::VirtualMachine::State::suspended);

    EXPECT_CALL(mock_monitor, persist_state_for(_, _));
    EXPECT_CALL(mock_monitor, on_resume());
    logger_scope.mock_logger->screen_logs(mpl::Level::error);
    logger_scope.mock_logger->expect_log(mpl::Level::error,
                                         "Qemu quit unexpectedly",
                                         testing::Exactly(0));

    machine->start(); // the handshake confirms the resume
    ASSERT_EQ(machine->fetch_state(), mp::VirtualMachine::State::starting);

    EXPECT_CALL(mock_monitor, persist_state_for(_, mp::VirtualMachine::State::running));
    machine->set_running();

    // A later finished signal (a crash, a graceful exit, a stop flow) must be handled as usual:
    // without clearing resume_in_flight once the handshake succeeds, this handler would be
    // skipped for the rest of the VM's life.
    EXPECT_CALL(mock_monitor, persist_state_for(_, mp::VirtualMachine::State::stopped)).Times(1);
    EXPECT_CALL(mock_monitor, on_shutdown()).Times(1); // runs right after the process is dropped
    logger_scope.mock_logger->expect_log(mpl::Level::error, "process finished with exit code 1");

    mp::ProcessState exit_state;
    exit_state.exit_code = 1;
    emit qemu_process->finished(exit_state);

    EXPECT_EQ(machine->fetch_state(), mp::VirtualMachine::State::stopped);
}

TEST_F(QemuBackend, throwsWhenQemuDiesBeforeQmpHandshake)
{
    NiceMock<mpt::MockVMStatusMonitor> mock_monitor;

    // A real child that exits immediately; its QProcess state stays stale ("running"), so only
    // the OS-level probe can tell it is gone - before any QMP output was ever produced
    QProcess dead_process;
    dead_process.start("mock_process", {"0"});
    ASSERT_TRUE(dead_process.waitForStarted(5000));
    ASSERT_TRUE(child_has_exited(dead_process));
    const auto dead_pid = static_cast<qint64>(dead_process.processId());

    mpt::MockProcess* qemu_process{nullptr};
    process_factory->register_callback([this, &qemu_process, dead_pid](mpt::MockProcess* process) {
        if (process->program().contains("qemu-system-") &&
            !process->arguments().contains(
                "-dump-vmstate")) // we only care about the actual vm process
        {
            qemu_process = process;
            EXPECT_CALL(*process, start()).WillRepeatedly([process] {
                emit process->state_changed(QProcess::Running);
                emit process->started();
            });
            EXPECT_CALL(*process, process_id()).WillRepeatedly(Return(dead_pid));
            // dies before any QMP output: detected via the OS, without any pumping
            EXPECT_CALL(*process, wait_for_ready_read(_)).Times(0);
            EXPECT_CALL(*process, read_all_standard_error())
                .WillOnce(Return("qemu-system-x86_64: Could not load snapshot 'suspend'"));
            // the death is reaped through QProcess, which reports the exit code
            EXPECT_CALL(*process, wait_for_finished(_)).WillOnce([process](auto...) {
                mp::ProcessState exit_state;
                exit_state.exit_code = 1;
                emit process->finished(exit_state);
                return true;
            });
        }
        else
        {
            // Have the fake `qemu-img` report the suspend snapshot, so that the VM starts out
            // suspended
            handle_external_process_calls(process);
        }
    });

    auto machine = make_vm_with_settable_state(mock_monitor);
    ASSERT_EQ(machine->fetch_state(), mp::VirtualMachine::State::suspended);

    EXPECT_CALL(mock_monitor, on_resume());
    EXPECT_CALL(mock_monitor, persist_state_for(_, _)).Times(AnyNumber());
    EXPECT_CALL(mock_monitor, persist_state_for(_, mp::VirtualMachine::State::stopped)).Times(0);
    EXPECT_CALL(mock_monitor, on_shutdown()).Times(0);
    logger_scope.mock_logger->screen_logs(mpl::Level::error);
    logger_scope.mock_logger->expect_log(
        mpl::Level::error,
        "Qemu quit unexpectedly while resuming from a suspended state");
    logger_scope.mock_logger->expect_log(mpl::Level::error, "process finished with exit code 1");

    MP_EXPECT_THROW_THAT(machine->start(),
                         mp::StartException,
                         AllOf(Property(&mp::StartException::name, Eq(machine->get_name())),
                               mpt::match_what(HasSubstr("Could not load snapshot 'suspend'"))));

    // the instance stays suspended: the snapshot is kept for recovery and nothing shut it down
    EXPECT_EQ(machine->fetch_state(), mp::VirtualMachine::State::suspended);

    const auto processes = process_factory->process_list();
    EXPECT_TRUE(std::none_of(processes.cbegin(), processes.cend(), [](const auto& info) {
        return info.command.contains("qemu-img") && info.arguments.contains("-d") &&
               info.arguments.contains(suspend_tag);
    }));

    dead_process.waitForFinished(5000); // let QProcess reap the child normally afterwards
}

TEST_F(QemuBackend, resumeDeathDoesNotSurfaceStaleErrorFromPreviousStart)
{
    NiceMock<mpt::MockVMStatusMonitor> mock_monitor;

    // A real child that has already exited, so the OS-level probe reports QEMU dead
    QProcess dead_process;
    dead_process.start("mock_process", {"0"});
    ASSERT_TRUE(dead_process.waitForStarted(5000));
    ASSERT_TRUE(child_has_exited(dead_process));
    const auto dead_pid = static_cast<qint64>(dead_process.processId());

    process_factory->register_callback([this, dead_pid](mpt::MockProcess* process) {
        if (process->program().contains("qemu-system-") &&
            !process->arguments().contains(
                "-dump-vmstate")) // we only care about the actual vm process
        {
            EXPECT_CALL(*process, start()).WillRepeatedly([process] {
                emit process->state_changed(QProcess::Running);
                emit process->started();
            });
            EXPECT_CALL(*process, process_id()).WillRepeatedly(Return(dead_pid));
            // dies before any QMP output, with no stderr ever reaching the error handler
            EXPECT_CALL(*process, wait_for_ready_read(_)).Times(0);
            EXPECT_CALL(*process, read_all_standard_error()).WillOnce(Return(QByteArray{}));
            // QProcess has already processed the death: nothing left to reap
            EXPECT_CALL(*process, running()).WillRepeatedly(Return(false));
            EXPECT_CALL(*process, wait_for_finished(_)).Times(0);
        }
        else
        {
            // Have the fake `qemu-img` report the suspend snapshot, so that the VM starts out
            // suspended
            handle_external_process_calls(process);
        }
    });

    auto machine = make_vm_with_settable_state(mock_monitor);
    ASSERT_EQ(machine->fetch_state(), mp::VirtualMachine::State::suspended);

    // simulate a failure left over from an earlier start of this instance
    machine->saved_error_msg = "stale error from a previous start";

    EXPECT_CALL(mock_monitor, on_resume());
    EXPECT_CALL(mock_monitor, persist_state_for(_, _)).Times(AnyNumber());
    logger_scope.mock_logger->screen_logs(mpl::Level::error);
    logger_scope.mock_logger->expect_log(
        mpl::Level::error,
        "Qemu quit unexpectedly while resuming from a suspended state");

    MP_EXPECT_THROW_THAT(
        machine->start(),
        mp::StartException,
        AllOf(Property(&mp::StartException::name, Eq(machine->get_name())),
              Not(mpt::match_what(HasSubstr("stale error from a previous start")))));

    dead_process.waitForFinished(5000); // let QProcess reap the child normally afterwards
}

TEST_F(QemuBackend, unparseableQmpOutputIsLoggedAndSkipped)
{
    NiceMock<mpt::MockVMStatusMonitor> mock_monitor;
    process_factory->register_callback([this](mpt::MockProcess* process) {
        if (process->program().contains("qemu-system-") &&
            !process->arguments().contains(
                "-dump-vmstate")) // we only care about the actual vm process
        {
            EXPECT_CALL(*process, start()).WillRepeatedly([process] {
                emit process->state_changed(QProcess::Running);
                emit process->started();
            });

            EXPECT_CALL(*process, write(_)).WillRepeatedly([process](const QByteArray& data) {
                auto json = boost::json::parse(std::string_view(data));
                if (value_to<std::string>(json.at("execute")) == "qmp_capabilities")
                {
                    EXPECT_CALL(*process, read_all_standard_output())
                        .WillRepeatedly(Return("{\"QMP\": {\"version\": {}}}\n"
                                               "{\"truncated hand\n"
                                               "{\"return\": {}}\n"));
                    emit process->ready_read_standard_output();
                }

                return data.size();
            });
        }
        else
        {
            handle_external_process_calls(process);
        }
    });

    auto machine = make_vm_with_settable_state(mock_monitor);
    ASSERT_EQ(machine->fetch_state(), mp::VirtualMachine::State::suspended);

    EXPECT_CALL(mock_monitor, on_resume());
    logger_scope.mock_logger->screen_logs(mpl::Level::warning);
    logger_scope.mock_logger->expect_log(mpl::Level::warning,
                                         "unparseable QMP output, skipping line");

    machine->start(); // the unparseable line is skipped; the handshake still completes
    EXPECT_EQ(machine->fetch_state(), mp::VirtualMachine::State::starting);
    EXPECT_CALL(mock_monitor, persist_state_for(_, mp::VirtualMachine::State::running));
    machine->set_running();
}

TEST_F(QemuBackend, liveQemuProcessIsNotReportedDeadDuringResumeWait)
{
    NiceMock<mpt::MockVMStatusMonitor> mock_monitor;

    // A child that stays alive for the duration of the wait: mock_process with more than one
    // argument blocks reading its standard input, which is never fed
    QProcess live_process;
    live_process.start("mock_process", {"0", "hold"});
    ASSERT_TRUE(live_process.waitForStarted(5000));
    ASSERT_GT(live_process.processId(), 0);
    const auto live_pid = static_cast<qint64>(live_process.processId());

    mpt::MockProcess* qemu_process{nullptr};
    process_factory->register_callback([this, &qemu_process, live_pid](mpt::MockProcess* process) {
        if (process->program().contains("qemu-system-") &&
            !process->arguments().contains(
                "-dump-vmstate")) // we only care about the actual vm process
        {
            qemu_process = process;
            EXPECT_CALL(*process, start()).WillRepeatedly([process] {
                emit process->state_changed(QProcess::Running);
                emit process->started();
            });
            EXPECT_CALL(*process, process_id()).WillRepeatedly(Return(live_pid));
            // a live QEMU that has not completed the handshake yet: no QMP output at all
            EXPECT_CALL(*process, wait_for_ready_read(_)).WillRepeatedly(Return(false));
        }
        else
        {
            handle_external_process_calls(process);
        }
    });

    auto machine = make_vm_with_settable_state(mock_monitor);
    ASSERT_EQ(machine->fetch_state(), mp::VirtualMachine::State::suspended);
    machine->qmp_resume_timeout = std::chrono::milliseconds(200);

    EXPECT_CALL(mock_monitor, on_resume());
    EXPECT_CALL(mock_monitor, persist_state_for(_, _)).Times(AnyNumber());
    logger_scope.mock_logger->screen_logs(mpl::Level::error);
    logger_scope.mock_logger->expect_log(
        mpl::Level::error,
        "Qemu quit unexpectedly while resuming from a suspended state",
        testing::Exactly(0));

    machine->start(); // the OS-level probe must keep reporting the process as alive

    EXPECT_EQ(machine->fetch_state(), mp::VirtualMachine::State::starting);

    machine->set_running(); // as the daemon would once ready; keeps the destructor quiet

    live_process.kill();
    ASSERT_TRUE(live_process.waitForFinished(5000));
}

TEST_F(QemuBackend, freshStartAfterResumeTimeoutIsNotMarkedSuspended)
{
    NiceMock<mpt::MockVMStatusMonitor> mock_monitor;

    // A child that stays alive for the duration of the resume wait, so that the wait times out
    QProcess live_process;
    live_process.start("mock_process", {"0", "hold"});
    ASSERT_TRUE(live_process.waitForStarted(5000));
    const auto live_pid = static_cast<qint64>(live_process.processId());

    // A child that has already exited, for the fresh start's qemu to die before any QMP output
    QProcess dead_process;
    dead_process.start("mock_process", {"0"});
    ASSERT_TRUE(dead_process.waitForStarted(5000));
    ASSERT_TRUE(child_has_exited(dead_process));
    const auto dead_pid = static_cast<qint64>(dead_process.processId());

    auto vm_start_count = std::make_shared<int>(0);
    mpt::MockProcess* qemu_process{nullptr};
    process_factory->register_callback(
        [this, &qemu_process, live_pid, dead_pid, vm_start_count](mpt::MockProcess* process) {
            if (process->program().contains("qemu-system-") &&
                !process->arguments().contains(
                    "-dump-vmstate")) // we only care about the actual vm process
            {
                qemu_process = process;
                EXPECT_CALL(*process, start()).WillRepeatedly([process] {
                    emit process->state_changed(QProcess::Running);
                    emit process->started();
                });

                if ((*vm_start_count)++ == 0) // the resume: a live, silent QEMU
                {
                    EXPECT_CALL(*process, process_id()).WillRepeatedly(Return(live_pid));
                    EXPECT_CALL(*process, wait_for_ready_read(_)).WillRepeatedly(Return(false));
                }
                else // the fresh start: the qemu dies before any QMP output
                {
                    EXPECT_CALL(*process, process_id()).WillRepeatedly(Return(dead_pid));
                    EXPECT_CALL(*process, wait_for_ready_read(_)).Times(0);
                }
            }
            else
            {
                handle_external_process_calls(process);
            }
        });

    auto machine = make_vm_with_settable_state(mock_monitor);
    ASSERT_EQ(machine->fetch_state(), mp::VirtualMachine::State::suspended);
    machine->qmp_resume_timeout = std::chrono::milliseconds(200);

    EXPECT_CALL(mock_monitor, on_resume()).Times(2);
    EXPECT_CALL(mock_monitor, persist_state_for(_, _)).Times(AnyNumber());
    EXPECT_CALL(mock_monitor, persist_state_for(_, mp::VirtualMachine::State::suspended)).Times(0);
    EXPECT_CALL(mock_monitor, persist_state_for(_, mp::VirtualMachine::State::stopped)).Times(2);
    logger_scope.mock_logger->screen_logs(mpl::Level::error);
    logger_scope.mock_logger->expect_log(mpl::Level::info,
                                         "Timed out waiting for QMP to confirm the resume");
    logger_scope.mock_logger->expect_log(mpl::Level::error, "process finished with exit code 1");

    // the resume wait times out; the daemon's async readiness flow would take over
    machine->start();
    EXPECT_EQ(machine->fetch_state(), mp::VirtualMachine::State::starting);

    // simulated recovery shutdown of the half-started instance: stopped, snapshot deleted
    mp::AutoJoinThread shutdown_thread{
        [&machine] { machine->shutdown(mp::VirtualMachine::ShutdownPolicy::Poweroff); }};
    while (machine->fetch_state() != mp::VirtualMachine::State::stopped)
        std::this_thread::sleep_for(std::chrono::milliseconds(1));
    MP_EXPECT_THROW_THAT(machine->wait_for_cloud_init(1ms),
                         mp::StartException,
                         Property(&mp::StartException::name, Eq(machine->get_name())));

    // a fresh start on the same VM object: the per-start suspend flag must not send it into the
    // resume wait, whose death path would mark this snapshot-less instance as suspended
    EXPECT_NO_THROW(machine->start());
    EXPECT_EQ(machine->fetch_state(), mp::VirtualMachine::State::starting);

    if (machine->fetch_state() == mp::VirtualMachine::State::starting)
    {
        // the fresh-boot qemu dies: upstream's normal failed-start path applies (not a suspended
        // restore); on_shutdown waits for the readiness check, as upstream sequences it
        mp::AutoJoinThread finishing_thread{[qemu_process]() {
            mp::ProcessState exit_state;
            exit_state.exit_code = 1;
            emit qemu_process->finished(exit_state);
        }};
        while (machine->fetch_state() != mp::VirtualMachine::State::stopped)
            std::this_thread::sleep_for(std::chrono::milliseconds(1));
        MP_EXPECT_THROW_THAT(machine->wait_for_cloud_init(1ms),
                             mp::StartException,
                             Property(&mp::StartException::name, Eq(machine->get_name())));
    }

    EXPECT_EQ(machine->fetch_state(), mp::VirtualMachine::State::stopped);

    live_process.kill();
    ASSERT_TRUE(live_process.waitForFinished(5000));
    dead_process.waitForFinished(5000); // let QProcess reap the child normally afterwards
}

TEST_F(QemuBackend, splitQmpHandshakeReplyIsReassembled)
{
    NiceMock<mpt::MockVMStatusMonitor> mock_monitor;

    mpt::MockProcess* qemu_process{nullptr};
    process_factory->register_callback([this, &qemu_process](mpt::MockProcess* process) {
        if (process->program().contains("qemu-system-") &&
            !process->arguments().contains(
                "-dump-vmstate")) // we only care about the actual vm process
        {
            qemu_process = process;
            EXPECT_CALL(*process, start()).WillRepeatedly([process] {
                emit process->state_changed(QProcess::Running);
                emit process->started();
            });
            EXPECT_CALL(*process, write(_)).WillRepeatedly(Return(0));

            // the handshake reply is split across two reads
            EXPECT_CALL(*process, wait_for_ready_read(_))
                .WillOnce([process](auto...) {
                    EXPECT_CALL(*process, read_all_standard_output())
                        .WillOnce(Return("{\"QMP\": {\"version\": {\"qemu\": {\"major\": 10, "
                                         "\"micro\": 0, \"minor\": 2}}}}\n{\"return\": {"));
                    emit process->ready_read_standard_output();
                    return true;
                })
                .WillOnce([process](auto...) {
                    EXPECT_CALL(*process, read_all_standard_output()).WillOnce(Return("}}\n"));
                    emit process->ready_read_standard_output();
                    return true;
                })
                .WillRepeatedly(Return(false));
        }
        else
        {
            handle_external_process_calls(process);
        }
    });

    auto machine = make_vm_with_settable_state(mock_monitor);
    ASSERT_EQ(machine->fetch_state(), mp::VirtualMachine::State::suspended);
    machine->qmp_resume_timeout = std::chrono::milliseconds(300);

    EXPECT_CALL(mock_monitor, on_resume());
    logger_scope.mock_logger->screen_logs(mpl::Level::error);
    logger_scope.mock_logger->expect_log(mpl::Level::info,
                                         "Timed out waiting for QMP to confirm the resume",
                                         testing::Exactly(0));
    logger_scope.mock_logger->expect_log(mpl::Level::warning,
                                         "unparseable QMP output, skipping line",
                                         testing::Exactly(0));

    const auto began = std::chrono::steady_clock::now();
    machine->start(); // the split reply is reassembled and completes the handshake
    EXPECT_LT(std::chrono::steady_clock::now() - began, std::chrono::seconds{2});

    EXPECT_EQ(machine->fetch_state(), mp::VirtualMachine::State::starting);
    EXPECT_CALL(mock_monitor, persist_state_for(_, mp::VirtualMachine::State::running));
    machine->set_running();
}

TEST_F(QemuBackend, resumeWaitTimesOutWithInstantPump)
{
    NiceMock<mpt::MockVMStatusMonitor> mock_monitor;

    QProcess live_process;
    live_process.start("mock_process", {"0", "hold"});
    ASSERT_TRUE(live_process.waitForStarted(5000));
    const auto live_pid = static_cast<qint64>(live_process.processId());

    mpt::MockProcess* qemu_process{nullptr};
    process_factory->register_callback([this, &qemu_process, live_pid](mpt::MockProcess* process) {
        if (process->program().contains("qemu-system-") &&
            !process->arguments().contains(
                "-dump-vmstate")) // we only care about the actual vm process
        {
            qemu_process = process;
            EXPECT_CALL(*process, start()).WillRepeatedly([process] {
                emit process->state_changed(QProcess::Running);
                emit process->started();
            });
            EXPECT_CALL(*process, process_id()).WillRepeatedly(Return(live_pid));
            // a pump that returns immediately with no output must never see a negative timeout
            EXPECT_CALL(*process, wait_for_ready_read(_)).WillRepeatedly([](int msecs) {
                EXPECT_GE(msecs, 0);
                return true;
            });
        }
        else
        {
            handle_external_process_calls(process);
        }
    });

    auto machine = make_vm_with_settable_state(mock_monitor);
    ASSERT_EQ(machine->fetch_state(), mp::VirtualMachine::State::suspended);
    machine->qmp_resume_timeout = std::chrono::milliseconds(200);

    EXPECT_CALL(mock_monitor, on_resume());
    EXPECT_CALL(mock_monitor, persist_state_for(_, _)).Times(AnyNumber());
    logger_scope.mock_logger->screen_logs(mpl::Level::error);
    logger_scope.mock_logger->expect_log(mpl::Level::info,
                                         "Timed out waiting for QMP to confirm the resume");

    const auto began = std::chrono::steady_clock::now();
    machine->start(); // exits via the timeout path: no hang past the deadline

    EXPECT_GE(std::chrono::steady_clock::now() - began, std::chrono::milliseconds{150});
    EXPECT_LT(std::chrono::steady_clock::now() - began, std::chrono::seconds{2});
    EXPECT_EQ(machine->fetch_state(), mp::VirtualMachine::State::starting);

    machine->set_running(); // as the daemon would once ready; keeps the destructor quiet

    live_process.kill();
    ASSERT_TRUE(live_process.waitForFinished(5000));
}

TEST_F(QemuBackend, qemuDeathAtTheDeadlineIsNotReportedAsTimeout)
{
    NiceMock<mpt::MockVMStatusMonitor> mock_monitor;

    // The liveness probe must see a live QEMU when the wait starts; the child that has already
    // exited stands for the QEMU that exits while the final wait is still pumping
    QProcess live_process;
    live_process.start("mock_process", {"0", "hold"});
    ASSERT_TRUE(live_process.waitForStarted(5000));
    const auto live_pid = static_cast<qint64>(live_process.processId());

    QProcess dead_process;
    dead_process.start("mock_process", {"0"});
    ASSERT_TRUE(dead_process.waitForStarted(5000));
    ASSERT_TRUE(child_has_exited(dead_process));
    const auto dead_pid = static_cast<qint64>(dead_process.processId());

    process_factory->register_callback([this, live_pid, dead_pid](mpt::MockProcess* process) {
        if (process->program().contains("qemu-system-") &&
            !process->arguments().contains(
                "-dump-vmstate")) // we only care about the actual vm process
        {
            EXPECT_CALL(*process, start()).WillRepeatedly([process] {
                emit process->state_changed(QProcess::Running);
                emit process->started();
            });
            // alive for the first probe; dead by the time the deadline has run out
            EXPECT_CALL(*process, process_id())
                .WillOnce(Return(live_pid))
                .WillRepeatedly(Return(dead_pid));

            // a silent QEMU whose wait outlives the deadline: by the time the wait gives up, the
            // QEMU has exited, and only the OS-level probe can tell
            EXPECT_CALL(*process, wait_for_ready_read(_))
                .WillOnce([](auto...) {
                    std::this_thread::sleep_for(std::chrono::milliseconds(400)); // past deadline
                    return false;
                })
                .WillRepeatedly(Return(false));
            // the death is reaped through QProcess, which reports the exit code
            EXPECT_CALL(*process, wait_for_finished(_)).WillOnce([process](auto...) {
                mp::ProcessState exit_state;
                exit_state.exit_code = 1;
                emit process->finished(exit_state);
                return true;
            });
            EXPECT_CALL(*process, read_all_standard_error())
                .WillOnce(Return("qemu-system-x86_64: died before completing the resume"));
            EXPECT_CALL(*process, process_state())
                .WillRepeatedly(Return(mp::ProcessState{1, std::nullopt}));
        }
        else
        {
            // Have the fake `qemu-img` report the suspend snapshot, so that the VM starts out
            // suspended
            handle_external_process_calls(process);
        }
    });

    auto machine = make_vm_with_settable_state(mock_monitor);
    ASSERT_EQ(machine->fetch_state(), mp::VirtualMachine::State::suspended);
    machine->qmp_resume_timeout = std::chrono::milliseconds(200);

    EXPECT_CALL(mock_monitor, on_resume());
    EXPECT_CALL(mock_monitor, persist_state_for(_, _)).Times(AnyNumber());
    EXPECT_CALL(mock_monitor, persist_state_for(_, mp::VirtualMachine::State::stopped)).Times(0);
    EXPECT_CALL(mock_monitor, on_shutdown()).Times(0);
    logger_scope.mock_logger->screen_logs(mpl::Level::error);
    logger_scope.mock_logger->expect_log(
        mpl::Level::error,
        "Qemu quit unexpectedly with exit code 1 while resuming from a suspended state");
    logger_scope.mock_logger->expect_log(mpl::Level::error, "process finished with exit code 1");
    // the death must win over the expired deadline: no timeout classification
    logger_scope.mock_logger->expect_log(mpl::Level::info,
                                         "Timed out waiting for QMP to confirm the resume",
                                         testing::Exactly(0));

    MP_EXPECT_THROW_THAT(machine->start(),
                         mp::StartException,
                         AllOf(Property(&mp::StartException::name, Eq(machine->get_name())),
                               mpt::match_what(HasSubstr("died before completing the resume"))));

    // the death path ran, not the timeout: the instance stays suspended, snapshot intact
    EXPECT_EQ(machine->fetch_state(), mp::VirtualMachine::State::suspended);

    const auto processes = process_factory->process_list();
    EXPECT_TRUE(std::none_of(processes.cbegin(), processes.cend(), [](const auto& info) {
        return info.command.contains("qemu-img") && info.arguments.contains("-d") &&
               info.arguments.contains(suspend_tag);
    }));

    live_process.kill();
    ASSERT_TRUE(live_process.waitForFinished(5000));
    dead_process.waitForFinished(5000); // let QProcess reap the child normally afterwards
}
