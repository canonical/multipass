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

#include "common.h"
#include "daemon_test_fixture.h"
#include "mock_file_ops.h"
#include "mock_permission_utils.h"
#include "mock_platform.h"
#include "mock_server_reader_writer.h"
#include "mock_settings.h"
#include "mock_snapshot.h"
#include "mock_virtual_machine.h"
#include "mock_virtual_machine_factory.h"
#include "mock_vm_image_vault.h"
#include "multipass/exceptions/snapshot_exceptions.h"

#include <multipass/constants.h>
#include <multipass/exceptions/not_implemented_on_this_backend_exception.h>

#include <QTimer>

#include <atomic>
#include <chrono>
#include <future>

namespace mp = multipass;
namespace mpt = multipass::test;

using namespace testing;

namespace
{
struct TestDaemonSnapshotRestoreBase : public mpt::DaemonTestFixture
{
    void SetUp() override
    {
        EXPECT_CALL(mock_settings, register_handler).WillRepeatedly(Return(nullptr));
        EXPECT_CALL(mock_settings, unregister_handler).Times(AnyNumber());
        config_builder.vault = std::make_unique<NiceMock<mpt::MockVMImageVault>>();
    }

    auto build_daemon_with_mock_instance()
    {
        const auto [temp_dir,
                    filename] = plant_instance_json(fake_json_contents(mac_addr, extra_interfaces));

        auto instance_ptr = std::make_unique<NiceMock<mpt::MockVirtualMachine>>();
        auto* ret_instance = instance_ptr.get();

        EXPECT_CALL(*instance_ptr, get_name).WillRepeatedly(ReturnRef(mock_instance_name));
        EXPECT_CALL(*instance_ptr, fetch_state)
            .WillRepeatedly(Return(mp::VirtualMachine::State::restarting));
        EXPECT_CALL(mock_factory, create_virtual_machine).WillOnce(Return(std::move(instance_ptr)));

        config_builder.data_directory = temp_dir->path();
        auto daemon = std::make_unique<mp::Daemon>(config_builder.build());

        return std::pair{std::move(daemon), ret_instance};
    }

    mpt::MockPlatform::GuardedMock mock_platform_injection{mpt::MockPlatform::inject<NiceMock>()};
    mpt::MockPlatform& mock_platform = *mock_platform_injection.first;

    mpt::MockSettings::GuardedMock mock_settings_injection =
        mpt::MockSettings::inject<StrictMock>();
    mpt::MockSettings& mock_settings = *mock_settings_injection.first;

    const mpt::MockPermissionUtils::GuardedMock mock_permission_utils_injection =
        mpt::MockPermissionUtils::inject<NiceMock>();
    mpt::MockPermissionUtils& mock_permission_utils = *mock_permission_utils_injection.first;

    mpt::MockVirtualMachineFactory& mock_factory = *use_a_mock_vm_factory();

    std::vector<mp::NetworkInterface> extra_interfaces;
    const std::string mac_addr{"52:54:00:73:76:28"};
    const std::string mock_instance_name{"real-zebraphant"};
};

struct TestDaemonSnapshot : public TestDaemonSnapshotRestoreBase
{
    using TestDaemonSnapshotRestoreBase::SetUp; // It seems this is what signals gtest the type to
                                                // use for test names
};

struct TestDaemonRestore : public TestDaemonSnapshotRestoreBase
{
    using TestDaemonSnapshotRestoreBase::SetUp; // It seems this is what signals gtest the type to
                                                // use for test names
};

struct SnapshotRPCTypes
{
    using Request = mp::SnapshotRequest;
    using Reply = mp::SnapshotReply;
    inline static constexpr auto daemon_slot_ptr = &mp::Daemon::snapshot;
};

struct RestoreRPCTypes
{
    using Request = mp::RestoreRequest;
    using Reply = mp::RestoreReply;
    inline static constexpr auto daemon_slot_ptr = &mp::Daemon::restore;
};

template <typename RPCTypes>
struct TestDaemonSnapshotRestoreCommon : public TestDaemonSnapshotRestoreBase
{
    using TestDaemonSnapshotRestoreBase::SetUp; // It seems this is what signals gtest the type to
                                                // use for test names
    using MockServer = StrictMock<
        mpt::MockServerReaderWriter<typename RPCTypes::Reply, typename RPCTypes::Request>>;
};

using RPCTypes = Types<SnapshotRPCTypes, RestoreRPCTypes>;
TYPED_TEST_SUITE(TestDaemonSnapshotRestoreCommon, RPCTypes);

TYPED_TEST(TestDaemonSnapshotRestoreCommon, failsOnMissingInstance)
{
    static constexpr auto missing_instance = "foo";
    typename TypeParam::Request request{};
    request.set_instance(missing_instance);

    mp::Daemon daemon{this->config_builder.build()};
    auto status = this->call_daemon_slot(daemon,
                                         TypeParam::daemon_slot_ptr,
                                         request,
                                         typename TestFixture::MockServer{});

    EXPECT_EQ(status.error_code(), grpc::StatusCode::NOT_FOUND);
    EXPECT_EQ(status.error_message(),
              fmt::format("instance \"{}\" does not exist", missing_instance));
}

TYPED_TEST(TestDaemonSnapshotRestoreCommon, failsOnActiveInstance)
{
    typename TypeParam::Request request{};
    request.set_instance(this->mock_instance_name);

    auto [daemon, instance] = this->build_daemon_with_mock_instance();
    EXPECT_CALL(*instance, fetch_state)
        .WillRepeatedly(Return(mp::VirtualMachine::State::restarting));

    auto status = this->call_daemon_slot(*daemon,
                                         TypeParam::daemon_slot_ptr,
                                         request,
                                         typename TestFixture::MockServer{});

    EXPECT_EQ(status.error_code(), grpc::FAILED_PRECONDITION);
    EXPECT_THAT(status.error_message(), HasSubstr("stopped"));
}

TEST_F(TestDaemonSnapshot, failsOnInvalidSnapshotName)
{
    mp::SnapshotRequest request{};
    request.set_instance(mock_instance_name);
    request.set_snapshot("%$@#*& \t\n nope, no.can.do");

    auto [daemon, instance] = build_daemon_with_mock_instance();
    EXPECT_CALL(*instance, fetch_state).WillRepeatedly(Return(mp::VirtualMachine::State::stopped));

    auto status = call_daemon_slot(
        *daemon,
        &mp::Daemon::snapshot,
        request,
        StrictMock<mpt::MockServerReaderWriter<mp::SnapshotReply, mp::SnapshotRequest>>{});

    EXPECT_EQ(status.error_code(), grpc::INVALID_ARGUMENT);
    EXPECT_THAT(status.error_message(), HasSubstr("Invalid snapshot name"));
}

TEST_F(TestDaemonSnapshot, failsOnRepeatedSnapshotName)
{
    static constexpr auto* snapshot_name = "Obelix";
    mp::SnapshotRequest request{};
    request.set_instance(mock_instance_name);
    request.set_snapshot(snapshot_name);

    auto [daemon, instance] = build_daemon_with_mock_instance();
    EXPECT_CALL(*instance, fetch_state).WillRepeatedly(Return(mp::VirtualMachine::State::stopped));
    EXPECT_CALL(*instance, take_snapshot(_, Eq(snapshot_name), _))
        .WillOnce(Throw(mp::SnapshotNameTakenException{mock_instance_name, snapshot_name}));

    auto server = StrictMock<mpt::MockServerReaderWriter<mp::SnapshotReply, mp::SnapshotRequest>>{};
    EXPECT_CALL(server,
                Write(Property(&mp::SnapshotReply::reply_message, Eq("Taking snapshot")), _))
        .WillOnce(Return(true));
    // On failure, the daemon still writes a final (empty) reply before reporting the error status
    EXPECT_CALL(server,
                Write(AllOf(Property(&mp::SnapshotReply::reply_message, IsEmpty()),
                            Property(&mp::SnapshotReply::snapshot, IsEmpty())),
                      _))
        .WillOnce(Return(true));

    auto status = call_daemon_slot(*daemon, &mp::Daemon::snapshot, request, server);

    EXPECT_EQ(status.error_code(), grpc::INVALID_ARGUMENT);
    EXPECT_THAT(status.error_message(),
                AllOf(HasSubstr(mock_instance_name), HasSubstr(snapshot_name)));
}

TEST_F(TestDaemonSnapshot, usesProvidedSnapshotProperties)
{
    static constexpr auto* snapshot_name = "orangutan";
    static constexpr auto* snapshot_comment = "not a monkey";

    mp::SnapshotRequest request{};
    request.set_instance(mock_instance_name);
    request.set_snapshot(snapshot_name);
    request.set_comment(snapshot_comment);

    auto [daemon, instance] = build_daemon_with_mock_instance();
    EXPECT_CALL(*instance, fetch_state).WillRepeatedly(Return(mp::VirtualMachine::State::stopped));

    auto snapshot = std::make_shared<NiceMock<mpt::MockSnapshot>>();
    EXPECT_CALL(*snapshot, get_name).WillOnce(Return(snapshot_name));
    EXPECT_CALL(*instance, take_snapshot(_, Eq(snapshot_name), Eq(snapshot_comment)))
        .WillOnce(Return(snapshot));

    auto server = StrictMock<mpt::MockServerReaderWriter<mp::SnapshotReply, mp::SnapshotRequest>>{};
    EXPECT_CALL(server,
                Write(Property(&mp::SnapshotReply::reply_message, Eq("Taking snapshot")), _))
        .WillOnce(Return(true));
    EXPECT_CALL(server, Write(Property(&mp::SnapshotReply::snapshot, Eq(snapshot_name)), _))
        .WillOnce(Return(true));

    auto status = call_daemon_slot(*daemon, &mp::Daemon::snapshot, request, server);

    EXPECT_EQ(status.error_code(), grpc::OK);
}

TEST_F(TestDaemonSnapshot, acceptsEmptySnapshotName)
{
    static constexpr auto* generated_name = "asdrubal";

    mp::SnapshotRequest request{};
    request.set_instance(mock_instance_name);

    auto [daemon, instance] = build_daemon_with_mock_instance();
    EXPECT_CALL(*instance, fetch_state).WillRepeatedly(Return(mp::VirtualMachine::State::stopped));

    auto snapshot = std::make_shared<NiceMock<mpt::MockSnapshot>>();
    EXPECT_CALL(*snapshot, get_name).WillOnce(Return(generated_name));
    EXPECT_CALL(*instance, take_snapshot(_, IsEmpty(), IsEmpty())).WillOnce(Return(snapshot));

    auto server = StrictMock<mpt::MockServerReaderWriter<mp::SnapshotReply, mp::SnapshotRequest>>{};
    EXPECT_CALL(server,
                Write(Property(&mp::SnapshotReply::reply_message, Eq("Taking snapshot")), _))
        .WillOnce(Return(true));
    EXPECT_CALL(server, Write(Property(&mp::SnapshotReply::snapshot, Eq(generated_name)), _))
        .WillOnce(Return(true));

    auto status = call_daemon_slot(*daemon, &mp::Daemon::snapshot, request, server);

    EXPECT_EQ(status.error_code(), grpc::OK);
}

TEST_F(TestDaemonSnapshot, restartOptionOnAlreadyStoppedInstanceStartsItAfterSnapshot)
{
    // Passing `--restart` on an instance that is already stopped/off is not an error: the
    // instance is not stopped again (it is already down), but it is still started back up after
    // the snapshot is taken, since `--restart` always leaves the instance running at the end.
    static constexpr auto* snapshot_name = "mongoose";

    mp::SnapshotRequest request{};
    request.set_instance(mock_instance_name);
    request.set_snapshot(snapshot_name);
    request.set_restart(true);

    auto [daemon, instance] = build_daemon_with_mock_instance();
    EXPECT_CALL(*instance, fetch_state).WillRepeatedly(Return(mp::VirtualMachine::State::stopped));
    EXPECT_CALL(*instance, shutdown).Times(0); // already stopped, so no need to stop it again
    EXPECT_CALL(*instance, start()).Times(1);
    EXPECT_CALL(*instance, wait_until_ssh_up).WillRepeatedly(Return());
    EXPECT_CALL(mock_settings, get(Eq(mp::mounts_key))).WillRepeatedly(Return("false"));

    auto snapshot = std::make_shared<NiceMock<mpt::MockSnapshot>>();
    EXPECT_CALL(*snapshot, get_name).WillOnce(Return(snapshot_name));
    EXPECT_CALL(*instance, take_snapshot(_, Eq(snapshot_name), _)).WillOnce(Return(snapshot));

    auto server = StrictMock<mpt::MockServerReaderWriter<mp::SnapshotReply, mp::SnapshotRequest>>{};
    // No "Stopping" message is expected (the instance was already stopped), but "Taking
    // snapshot", "Restarting", and the final reply are.
    EXPECT_CALL(server,
                Write(Property(&mp::SnapshotReply::reply_message, Eq("Taking snapshot")), _))
        .WillOnce(Return(true));
    EXPECT_CALL(server,
                Write(Property(&mp::SnapshotReply::reply_message,
                               Eq(fmt::format("Restarting {}", mock_instance_name))),
                      _))
        .WillOnce(Return(true));
    EXPECT_CALL(server, Write(Property(&mp::SnapshotReply::snapshot, Eq(snapshot_name)), _))
        .WillOnce(Return(true));

    auto status = call_daemon_slot(*daemon, &mp::Daemon::snapshot, request, server);

    EXPECT_EQ(status.error_code(), grpc::OK);
}

TEST_F(TestDaemonSnapshot, restartOptionOnSuspendedInstanceSucceeds)
{
    mp::SnapshotRequest request{};
    request.set_instance(mock_instance_name);
    request.set_restart(true);

    auto state = mp::VirtualMachine::State::suspended;
    auto [daemon, instance] = build_daemon_with_mock_instance();
    EXPECT_CALL(*instance, fetch_state).WillRepeatedly(ReturnPointee(&state));
    EXPECT_CALL(*instance, start()).WillRepeatedly([&state] {
        state = mp::VirtualMachine::State::starting;
    });
    EXPECT_CALL(*instance, wait_until_ssh_up).WillRepeatedly([&state](auto) {
        state = mp::VirtualMachine::State::running;
    });
    EXPECT_CALL(*instance, shutdown).WillRepeatedly([&state](auto) {
        state = mp::VirtualMachine::State::stopped;
    });
    EXPECT_CALL(mock_settings, get(Eq(mp::mounts_key))).WillRepeatedly(Return("false"));
    EXPECT_CALL(*instance, take_snapshot)
        .WillOnce(Return(std::make_shared<NiceMock<mpt::MockSnapshot>>()));

    auto server = StrictMock<mpt::MockServerReaderWriter<mp::SnapshotReply, mp::SnapshotRequest>>{};
    EXPECT_CALL(server, Write(_, _)).WillRepeatedly(Return(true));

    auto status = call_daemon_slot(*daemon, &mp::Daemon::snapshot, request, server);

    EXPECT_EQ(status.error_code(), grpc::OK) << status.error_message();
}

TEST_F(TestDaemonSnapshot, snapshotResumesSuspendedInstanceBeforeStoppingIt)
{
    mp::SnapshotRequest request{};
    request.set_instance(mock_instance_name);
    request.set_restart(true);

    auto state = mp::VirtualMachine::State::suspended;
    auto [daemon, instance] = build_daemon_with_mock_instance();
    EXPECT_CALL(*instance, fetch_state).WillRepeatedly(ReturnPointee(&state));
    EXPECT_CALL(*instance, wait_until_ssh_up).WillRepeatedly([&state](auto) {
        state = mp::VirtualMachine::State::running;
    });
    EXPECT_CALL(mock_settings, get(Eq(mp::mounts_key))).WillRepeatedly(Return("false"));
    EXPECT_CALL(*instance, take_snapshot)
        .WillOnce(Return(std::make_shared<NiceMock<mpt::MockSnapshot>>()));

    {
        InSequence seq;
        // Resume first, so that the instance can then be shut down cleanly
        EXPECT_CALL(*instance, start()).WillOnce([&state] {
            state = mp::VirtualMachine::State::starting;
        });
        EXPECT_CALL(*instance, shutdown).WillOnce([&state](auto) {
            state = mp::VirtualMachine::State::stopped;
        });
        EXPECT_CALL(*instance, start()).WillOnce([&state] {
            state = mp::VirtualMachine::State::starting;
        });
    }

    auto server = StrictMock<mpt::MockServerReaderWriter<mp::SnapshotReply, mp::SnapshotRequest>>{};
    EXPECT_CALL(server, Write(_, _)).WillRepeatedly(Return(true));
    EXPECT_CALL(server,
                Write(Property(&mp::SnapshotReply::reply_message,
                               Eq(fmt::format("Starting {}", mock_instance_name))),
                      _))
        .WillOnce(Return(true));

    auto status = call_daemon_slot(*daemon, &mp::Daemon::snapshot, request, server);

    EXPECT_EQ(status.error_code(), grpc::OK) << status.error_message();
}

TEST_F(TestDaemonSnapshot, snapshotDoesNotResumeInstanceThatIsNotSuspended)
{
    mp::SnapshotRequest request{};
    request.set_instance(mock_instance_name);
    request.set_restart(true);

    auto state = mp::VirtualMachine::State::running;
    auto [daemon, instance] = build_daemon_with_mock_instance();
    EXPECT_CALL(*instance, fetch_state).WillRepeatedly(ReturnPointee(&state));
    EXPECT_CALL(*instance, wait_until_ssh_up).WillRepeatedly([&state](auto) {
        state = mp::VirtualMachine::State::running;
    });
    EXPECT_CALL(mock_settings, get(Eq(mp::mounts_key))).WillRepeatedly(Return("false"));
    EXPECT_CALL(*instance, take_snapshot)
        .WillOnce(Return(std::make_shared<NiceMock<mpt::MockSnapshot>>()));

    {
        InSequence seq;
        // Stopped straight away; the only start is the one after the snapshot is taken
        EXPECT_CALL(*instance, shutdown).WillOnce([&state](auto) {
            state = mp::VirtualMachine::State::stopped;
        });
        EXPECT_CALL(*instance, start()).WillOnce([&state] {
            state = mp::VirtualMachine::State::starting;
        });
    }

    auto server = StrictMock<mpt::MockServerReaderWriter<mp::SnapshotReply, mp::SnapshotRequest>>{};
    EXPECT_CALL(server, Write(_, _)).WillRepeatedly(Return(true));
    EXPECT_CALL(server,
                Write(Property(&mp::SnapshotReply::reply_message,
                               Eq(fmt::format("Starting {}", mock_instance_name))),
                      _))
        .Times(0);

    auto status = call_daemon_slot(*daemon, &mp::Daemon::snapshot, request, server);

    EXPECT_EQ(status.error_code(), grpc::OK) << status.error_message();
}

TEST_F(TestDaemonSnapshot, snapshotOfSuspendedInstanceDoesNotBlockMainThreadWhileItResumes)
{
    static constexpr auto* snapshot_name = "meerkat";

    mp::SnapshotRequest request{};
    request.set_instance(mock_instance_name);
    request.set_snapshot(snapshot_name);
    request.set_restart(true);

    auto state = mp::VirtualMachine::State::suspended;
    auto [daemon, instance] = build_daemon_with_mock_instance();
    EXPECT_CALL(*instance, fetch_state).WillRepeatedly(ReturnPointee(&state));
    EXPECT_CALL(mock_settings, get(Eq(mp::mounts_key))).WillRepeatedly(Return("false"));

    std::promise<void> event_processed;
    auto event_processed_future = event_processed.get_future();
    std::atomic_bool main_thread_was_responsive{false};
    std::atomic_int ssh_waits{0};

    EXPECT_CALL(*instance, start())
        .WillOnce([&state, &event_processed] {
            state = mp::VirtualMachine::State::starting;
            QTimer::singleShot(0, [&event_processed] { event_processed.set_value(); });
        })
        .WillOnce([&state] { state = mp::VirtualMachine::State::starting; });
    EXPECT_CALL(*instance, wait_until_ssh_up).Times(2).WillRepeatedly([&](auto) {
        // The first wait is the resume one, in a worker thread
        if (ssh_waits++ == 0)
            main_thread_was_responsive = event_processed_future.wait_for(
                                             std::chrono::seconds(10)) == std::future_status::ready;
        state = mp::VirtualMachine::State::running;
    });
    EXPECT_CALL(*instance, shutdown).WillOnce([&state](auto) {
        state = mp::VirtualMachine::State::stopped;
    });

    auto snapshot = std::make_shared<NiceMock<mpt::MockSnapshot>>();
    EXPECT_CALL(*snapshot, get_name).WillOnce(Return(snapshot_name));
    EXPECT_CALL(*instance, take_snapshot(_, Eq(snapshot_name), _)).WillOnce(Return(snapshot));

    auto server = StrictMock<mpt::MockServerReaderWriter<mp::SnapshotReply, mp::SnapshotRequest>>{};
    EXPECT_CALL(server, Write(_, _)).WillRepeatedly(Return(true)); // e.g. "Restarting"

    auto status = call_daemon_slot(*daemon, &mp::Daemon::snapshot, request, server);

    EXPECT_TRUE(main_thread_was_responsive);
    EXPECT_EQ(status.error_code(), grpc::OK) << status.error_message();
}

TEST_F(TestDaemonSnapshot, snapshotFailsWithoutSnapshottingWhenSuspendedInstanceFailsToResume)
{
    mp::SnapshotRequest request{};
    request.set_instance(mock_instance_name);
    request.set_restart(true);

    auto [daemon, instance] = build_daemon_with_mock_instance();
    EXPECT_CALL(*instance, fetch_state)
        .WillRepeatedly(Return(mp::VirtualMachine::State::suspended));
    EXPECT_CALL(*instance, start()).Times(1);
    EXPECT_CALL(*instance, wait_until_ssh_up)
        .WillOnce(Throw(std::runtime_error{"ssh timed out resuming"}));
    EXPECT_CALL(*instance, shutdown).Times(0);
    EXPECT_CALL(*instance, take_snapshot).Times(0);

    auto server = StrictMock<mpt::MockServerReaderWriter<mp::SnapshotReply, mp::SnapshotRequest>>{};
    EXPECT_CALL(server,
                Write(Property(&mp::SnapshotReply::reply_message,
                               Eq(fmt::format("Starting {}", mock_instance_name))),
                      _))
        .WillOnce(Return(true));

    auto status = call_daemon_slot(*daemon, &mp::Daemon::snapshot, request, server);

    EXPECT_EQ(status.error_code(), grpc::INTERNAL);
    EXPECT_THAT(status.error_message(), HasSubstr("ssh timed out resuming"));
}

TEST_F(TestDaemonSnapshot, snapshotRechecksInstanceStateAfterItResumes)
{
    mp::SnapshotRequest request{};
    request.set_instance(mock_instance_name);
    request.set_restart(true);

    auto state = mp::VirtualMachine::State::suspended;
    auto [daemon, instance] = build_daemon_with_mock_instance();
    EXPECT_CALL(*instance, fetch_state).WillRepeatedly(ReturnPointee(&state));
    EXPECT_CALL(*instance, start()).WillOnce([&state] {
        state = mp::VirtualMachine::State::starting;
    });
    // While waiting, something else (e.g. another request) changes the instance's state
    EXPECT_CALL(*instance, wait_until_ssh_up).WillOnce([&state](auto) {
        state = mp::VirtualMachine::State::unavailable;
    });
    EXPECT_CALL(*instance, shutdown).Times(0);
    EXPECT_CALL(*instance, take_snapshot).Times(0);

    auto server = StrictMock<mpt::MockServerReaderWriter<mp::SnapshotReply, mp::SnapshotRequest>>{};
    EXPECT_CALL(server,
                Write(Property(&mp::SnapshotReply::reply_message,
                               Eq(fmt::format("Starting {}", mock_instance_name))),
                      _))
        .WillOnce(Return(true));

    auto status = call_daemon_slot(*daemon, &mp::Daemon::snapshot, request, server);

    EXPECT_EQ(status.error_code(), grpc::FAILED_PRECONDITION);
    EXPECT_THAT(status.error_message(), HasSubstr("stopped"));
}

TEST_F(TestDaemonRestore, failsIfBackendDoesNotSupportSnapshots)
{
    mp::RestoreRequest request{};
    request.set_instance(mock_instance_name);

    auto [daemon, instance] = build_daemon_with_mock_instance();
    EXPECT_CALL(*instance, fetch_state).WillRepeatedly(Return(mp::VirtualMachine::State::stopped));
    EXPECT_CALL(*instance, get_snapshot(A<const std::string&>()))
        .WillOnce(Throw(mp::NotImplementedOnThisBackendException{"snapshots"}));

    auto status = call_daemon_slot(
        *daemon,
        &mp::Daemon::restore,
        request,
        StrictMock<mpt::MockServerReaderWriter<mp::RestoreReply, mp::RestoreRequest>>{});

    EXPECT_EQ(status.error_code(), grpc::StatusCode::INTERNAL);
    EXPECT_THAT(status.error_message(),
                AllOf(HasSubstr("not implemented"), HasSubstr("snapshots")));
}

TEST_F(TestDaemonRestore, failsOnMissingSnapshotName)
{
    static constexpr auto* missing_snapshot_name = "albatross";
    mp::RestoreRequest request{};
    request.set_instance(mock_instance_name);
    request.set_snapshot(missing_snapshot_name);

    auto [daemon, instance] = build_daemon_with_mock_instance();
    EXPECT_CALL(*instance, fetch_state).WillRepeatedly(Return(mp::VirtualMachine::State::stopped));
    EXPECT_CALL(*instance, get_snapshot(TypedEq<const std::string&>(missing_snapshot_name)))
        .WillOnce(Throw(mp::NoSuchSnapshotException{mock_instance_name, missing_snapshot_name}));

    auto status = call_daemon_slot(
        *daemon,
        &mp::Daemon::restore,
        request,
        StrictMock<mpt::MockServerReaderWriter<mp::RestoreReply, mp::RestoreRequest>>{});

    EXPECT_EQ(status.error_code(), grpc::StatusCode::NOT_FOUND);
    EXPECT_THAT(status.error_message(),
                AllOf(HasSubstr("No such snapshot"),
                      HasSubstr(mock_instance_name),
                      HasSubstr(missing_snapshot_name)));
}

TEST_F(TestDaemonRestore, restoresSnapshotDirectlyIfDestructive)
{
    static constexpr auto* snapshot_name = "dodo";
    mp::RestoreRequest request{};
    request.set_instance(mock_instance_name);
    request.set_snapshot(snapshot_name);
    request.set_destructive(true);

    auto [daemon, instance] = build_daemon_with_mock_instance();
    EXPECT_CALL(*instance, fetch_state).WillRepeatedly(Return(mp::VirtualMachine::State::stopped));
    EXPECT_CALL(*instance, restore_snapshot(Eq(snapshot_name), _)).Times(1);

    StrictMock<mpt::MockServerReaderWriter<mp::RestoreReply, mp::RestoreRequest>> server{};
    EXPECT_CALL(server, Write).Times(2);
    auto status = call_daemon_slot(*daemon, &mp::Daemon::restore, request, server);

    EXPECT_EQ(status.error_code(), grpc::OK);
}

TEST_F(TestDaemonRestore, persistsInstancesOnceWhenRestoreChangesMounts)
{
    static constexpr auto* snapshot_name = "dodo";
    const mp::VMMountMap restored_mounts{
        {"/home/ubuntu/mnt", {"/host/src", {}, {}, mp::VMMount::MountType::Native}}};

    const auto [temp_dir,
                filename] = plant_instance_json(fake_json_contents(mac_addr, extra_interfaces));
    config_builder.data_directory = temp_dir->path();

    mp::VMStatusMonitor* monitor = nullptr;
    auto instance_ptr = std::make_unique<NiceMock<mpt::MockVirtualMachine>>();
    auto* instance = instance_ptr.get();
    EXPECT_CALL(*instance, get_name).WillRepeatedly(ReturnRef(mock_instance_name));
    EXPECT_CALL(*instance, fetch_state).WillRepeatedly(Return(mp::VirtualMachine::State::stopped));
    EXPECT_CALL(*instance, restore_snapshot(Eq(snapshot_name), _))
        .WillOnce([&](const std::string&, mp::VMSpecs& specs) {
            specs.num_cores += 1;
            monitor->update_mounts_for(mock_instance_name, restored_mounts);
        });
    EXPECT_CALL(mock_factory, create_virtual_machine)
        .WillOnce([&](const auto&, const auto&, mp::VMStatusMonitor& mon) {
            monitor = &mon;
            return std::move(instance_ptr);
        });

    mp::Daemon daemon{config_builder.build()};

    auto [mock_file_ops, file_ops_guard] = mpt::MockFileOps::inject<NiceMock>();
    EXPECT_CALL(*mock_file_ops, write_transactionally(Eq(filename), _)).Times(1);

    mp::RestoreRequest request{};
    request.set_instance(mock_instance_name);
    request.set_snapshot(snapshot_name);
    request.set_destructive(true);

    StrictMock<mpt::MockServerReaderWriter<mp::RestoreReply, mp::RestoreRequest>> server{};
    EXPECT_CALL(server, Write).Times(2);
    auto status = call_daemon_slot(daemon, &mp::Daemon::restore, request, server);

    EXPECT_EQ(status.error_code(), grpc::OK);
}

TEST_F(TestDaemonRestore, persistsInstancesWhenRestoreChangesOnlyNonMountSpecs)
{
    static constexpr auto* snapshot_name = "dodo";
    const auto [temp_dir,
                filename] = plant_instance_json(fake_json_contents(mac_addr, extra_interfaces));
    config_builder.data_directory = temp_dir->path();

    auto instance_ptr = std::make_unique<NiceMock<mpt::MockVirtualMachine>>();
    auto* instance = instance_ptr.get();
    EXPECT_CALL(*instance, get_name).WillRepeatedly(ReturnRef(mock_instance_name));
    EXPECT_CALL(*instance, fetch_state).WillRepeatedly(Return(mp::VirtualMachine::State::stopped));
    EXPECT_CALL(*instance, restore_snapshot(Eq(snapshot_name), _))
        .WillOnce([](const std::string&, mp::VMSpecs& specs) { specs.num_cores += 1; });
    EXPECT_CALL(mock_factory, create_virtual_machine).WillOnce(Return(std::move(instance_ptr)));

    mp::Daemon daemon{config_builder.build()};

    auto [mock_file_ops, file_ops_guard] = mpt::MockFileOps::inject<NiceMock>();
    EXPECT_CALL(*mock_file_ops, write_transactionally(Eq(filename), _)).Times(1);

    mp::RestoreRequest request{};
    request.set_instance(mock_instance_name);
    request.set_snapshot(snapshot_name);
    request.set_destructive(true);

    StrictMock<mpt::MockServerReaderWriter<mp::RestoreReply, mp::RestoreRequest>> server{};
    EXPECT_CALL(server, Write).Times(2);
    auto status = call_daemon_slot(daemon, &mp::Daemon::restore, request, server);

    EXPECT_EQ(status.error_code(), grpc::OK);
}

} // namespace
