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
#include "mock_logger.h"
#include "temp_dir.h"

#include <multipass/exceptions/mount_exceptions.h>
#include <multipass/exceptions/sshfs_missing_error.h>
#include <multipass/mount_handler.h>
#include <multipass/signal.h>
#include <shared/virtual_machine_mounts.h>

#include <atomic>
#include <future>
#include <stdexcept>

namespace mp = multipass;
namespace mpl = multipass::logging;
namespace mpt = multipass::test;
using namespace testing;

namespace
{
using MountMap = mp::VMMountMap;

struct TestMountHandler : public mp::MountHandler
{
    TestMountHandler(const std::string& target, const mp::VMMount& spec)
        : MountHandler{nullptr, nullptr, spec, target}
    {
    }

    ~TestMountHandler() override
    {
        destroyed();
    }

    MOCK_METHOD(void, destroyed, ());
    MOCK_METHOD(void, activate_impl, (mp::ServerVariant, std::chrono::milliseconds), (override));
    MOCK_METHOD(void, deactivate_impl, (bool), (override));
};

struct VirtualMachineMounts : public Test
{
    ~VirtualMachineMounts() override
    {
        mounts.unload();
    }

    NiceMock<TestMountHandler>* expect_handler(const std::string& target, const mp::VMMount& spec)
    {
        auto handler = std::make_unique<NiceMock<TestMountHandler>>(target, spec);
        auto* raw = handler.get();
        EXPECT_CALL(make_handler, Call(target, spec)).WillOnce(Return(std::move(handler)));

        return raw;
    }

    // Adds a mount without activating it
    NiceMock<TestMountHandler>* add_inactive(const std::string& target, const mp::VMMount& spec)
    {
        auto* handler = expect_handler(target, spec);
        EXPECT_CALL(report, Call(_));
        mounts.add(target, spec, server, /*activate=*/false);
        Mock::VerifyAndClearExpectations(&report);

        return handler;
    }

    mpt::TempDir source_dir;
    const mp::VMMount native{source_dir.path().toStdString(),
                             {},
                             {},
                             mp::VMMount::MountType::Native};
    const mp::VMMount classic{source_dir.path().toStdString(),
                              {},
                              {},
                              mp::VMMount::MountType::Classic};
    const mp::ServerVariant server{};

    StrictMock<MockFunction<mp::MountHandler::UPtr(const std::string&, const mp::VMMount&)>>
        make_handler;
    StrictMock<MockFunction<void(const MountMap&)>> report;
    mp::VirtualMachineMounts mounts{"vm", make_handler.AsStdFunction(), report.AsStdFunction()};
};

TEST_F(VirtualMachineMounts, loadKeepsFailedMountsRecordsErrorAndRetriesOnActivate)
{
    auto* good = expect_handler("/good", native);
    EXPECT_CALL(make_handler, Call("/bad", _)).WillOnce(Throw(std::runtime_error{"no source"}));

    mounts.load({{"/good", native}, {"/bad", native}});
    EXPECT_EQ(mounts.specs(), (MountMap{{"/good", native}, {"/bad", native}}));
    EXPECT_THAT(mounts.errors(), ElementsAre(Pair("/bad", "no source")));

    auto* recovered = expect_handler("/bad", native);
    EXPECT_CALL(*good, activate_impl);
    EXPECT_CALL(*recovered, activate_impl);
    EXPECT_THAT(mounts.activate_all(server).failed, IsEmpty());
    EXPECT_THAT(mounts.errors(), IsEmpty());
}

TEST_F(VirtualMachineMounts, prepareAllRetriesFailedHandlersAndUpdatesErrors)
{
    auto* good = expect_handler("/good", native);
    EXPECT_CALL(make_handler, Call("/bad", _))
        .WillOnce(Throw(std::runtime_error{"no source"}))
        .WillOnce(Throw(std::runtime_error{"still missing"}));

    mounts.load({{"/good", native}, {"/bad", native}});
    EXPECT_THAT(mounts.errors(), ElementsAre(Pair("/bad", "no source")));

    mounts.prepare_all();
    EXPECT_THAT(mounts.errors(), ElementsAre(Pair("/bad", "still missing")));

    auto* recovered = expect_handler("/bad", native);
    mounts.prepare_all();
    EXPECT_THAT(mounts.errors(), IsEmpty());

    EXPECT_CALL(*good, activate_impl);
    EXPECT_CALL(*recovered, activate_impl);
    EXPECT_THAT(mounts.activate_all(server).failed, IsEmpty());
}

TEST_F(VirtualMachineMounts, removeWorksOnFailedToLoadMount)
{
    EXPECT_CALL(make_handler, Call("/bad", _)).WillOnce(Throw(std::runtime_error{"no source"}));
    mounts.load({{"/bad", native}});
    EXPECT_THAT(mounts.errors(), ElementsAre(Pair("/bad", "no source")));

    EXPECT_CALL(report, Call(MountMap{}));
    mounts.remove("/bad");
    EXPECT_TRUE(mounts.empty());
    EXPECT_THAT(mounts.errors(), IsEmpty());
}

TEST_F(VirtualMachineMounts, loadDoesNotReportWhenAllMountsLoad)
{
    expect_handler("/good", native);

    mounts.load({{"/good", native}});
    EXPECT_EQ(mounts.specs(), (MountMap{{"/good", native}}));
}

TEST_F(VirtualMachineMounts, addActivatesWhenRequestedAndReports)
{
    auto* handler = expect_handler("/t", native);
    EXPECT_CALL(*handler, activate_impl);
    EXPECT_CALL(report, Call(MountMap{{"/t", native}})).WillOnce([&](const MountMap& reported) {
        EXPECT_EQ(mounts.specs(), reported);
    });

    mounts.add("/t", native, server, /*activate=*/true);
}

TEST_F(VirtualMachineMounts, addDoesNotActivateWhenNotRequested)
{
    auto* handler = expect_handler("/t", native);
    EXPECT_CALL(*handler, activate_impl).Times(0);
    EXPECT_CALL(report, Call(MountMap{{"/t", native}}));

    mounts.add("/t", native, server, /*activate=*/false);
    EXPECT_EQ(mounts.specs(), (MountMap{{"/t", native}}));
}

TEST_F(VirtualMachineMounts, addRejectsTargetInUse)
{
    add_inactive("/t", native);

    EXPECT_THROW(mounts.add("/t", classic, server, /*activate=*/false), mp::MountTargetInUseError);
    EXPECT_EQ(mounts.specs(), (MountMap{{"/t", native}}));
}

TEST_F(VirtualMachineMounts, concurrentAddsWaitForActivationThenCheckTheirTargets)
{
    mp::Signal activating, release;
    auto* handler = expect_handler("/t", native);
    expect_handler("/other", classic);
    EXPECT_CALL(*handler, activate_impl).WillOnce([&](auto&&...) {
        activating.signal();
        release.wait();
    });
    EXPECT_CALL(report, Call(MountMap{{"/t", native}}));
    EXPECT_CALL(report, Call(MountMap{{"/t", native}, {"/other", classic}}));

    auto first = std::async(std::launch::async,
                            [&] { mounts.add("/t", native, server, /*activate=*/true); });
    activating.wait();

    auto duplicate = std::async(std::launch::async,
                                [&] { mounts.add("/t", classic, server, /*activate=*/true); });
    auto other = std::async(std::launch::async,
                            [&] { mounts.add("/other", classic, server, /*activate=*/true); });
    EXPECT_EQ(duplicate.wait_for(std::chrono::milliseconds{50}), std::future_status::timeout);
    EXPECT_EQ(other.wait_for(std::chrono::milliseconds{50}), std::future_status::timeout);
    EXPECT_THAT(mounts.specs(), IsEmpty());

    release.signal();
    first.get();
    EXPECT_THROW(duplicate.get(), mp::MountTargetInUseError);
    other.get();
}

TEST_F(VirtualMachineMounts, addWrapsActivationFailuresAndRollsBack)
{
    auto* handler = expect_handler("/t", native);
    EXPECT_CALL(*handler, activate_impl).WillOnce(Throw(std::runtime_error{"boom"}));

    MP_EXPECT_THROW_THAT(mounts.add("/t", native, server, /*activate=*/true),
                         mp::MountActivationError,
                         mpt::match_what(StrEq("boom")));
    EXPECT_TRUE(mounts.empty());

    expect_handler("/t", native);
    EXPECT_CALL(report, Call(_));
    EXPECT_NO_THROW(mounts.add("/t", native, server, /*activate=*/false));
}

TEST_F(VirtualMachineMounts, addPropagatesSshfsMissingUnwrapped)
{
    auto* handler = expect_handler("/t", classic);
    EXPECT_CALL(*handler, activate_impl).WillOnce(Throw(mp::SSHFSMissingError{}));

    EXPECT_THROW(mounts.add("/t", classic, server, /*activate=*/true), mp::SSHFSMissingError);
    EXPECT_TRUE(mounts.empty());
}

TEST_F(VirtualMachineMounts, addPropagatesCreationFailuresAndReleasesTarget)
{
    EXPECT_CALL(make_handler, Call("/t", _)).WillOnce(Throw(std::runtime_error{"no source"}));

    MP_EXPECT_THROW_THAT(mounts.add("/t", native, server, /*activate=*/false),
                         std::runtime_error,
                         mpt::match_what(StrEq("no source")));
    EXPECT_TRUE(mounts.empty());
}

TEST_F(VirtualMachineMounts, removeDeactivatesThenErasesAndReports)
{
    auto* handler = expect_handler("/t", native);
    expect_handler("/kept", native);
    EXPECT_CALL(report, Call(_)).Times(2);
    mounts.add("/t", native, server, /*activate=*/true);
    mounts.add("/kept", native, server, /*activate=*/true);

    InSequence seq;
    EXPECT_CALL(*handler, deactivate_impl(false));
    EXPECT_CALL(report, Call(MountMap{{"/kept", native}}));

    mounts.remove("/t");
    EXPECT_EQ(mounts.specs(), (MountMap{{"/kept", native}}));
    EXPECT_THROW(mounts.remove("/t"), mp::MountNotFoundError);
}

TEST_F(VirtualMachineMounts, removeKeepsMountWhenDeactivationFails)
{
    auto* handler = expect_handler("/t", native);
    EXPECT_CALL(report, Call(_));
    mounts.add("/t", native, server, /*activate=*/true);

    EXPECT_CALL(*handler, deactivate_impl(false)).WillOnce(Throw(std::runtime_error{"busy"}));

    EXPECT_THROW(mounts.remove("/t"), std::runtime_error);
    EXPECT_EQ(mounts.specs(), (MountMap{{"/t", native}}));

    EXPECT_CALL(*handler, deactivate_impl(false));
    EXPECT_CALL(report, Call(MountMap{}));
    mounts.remove("/t");
    EXPECT_TRUE(mounts.empty());
}

TEST_F(VirtualMachineMounts, removeThrowsForUnknownTarget)
{
    EXPECT_THROW(mounts.remove("/nope"), mp::MountNotFoundError);
}

TEST_F(VirtualMachineMounts, removeAllReturnsFailuresAndReportsOnce)
{
    auto logger_scope = mpt::MockLogger::inject(mpl::Level::warning);
    logger_scope.mock_logger->screen_logs(mpl::Level::warning);
    logger_scope.mock_logger->expect_log(mpl::Level::warning,
                                         R"(Failed to remove mount "/busy" from 'vm': busy)");

    auto* busy = expect_handler("/busy", native);
    expect_handler("/free", native);
    EXPECT_CALL(report, Call(_)).Times(2);
    mounts.add("/busy", native, server, /*activate=*/true);
    mounts.add("/free", native, server, /*activate=*/true);

    EXPECT_CALL(*busy, deactivate_impl).WillOnce(Throw(std::runtime_error{"busy"}));
    EXPECT_CALL(report, Call(MountMap{{"/busy", native}}));

    EXPECT_THAT(mounts.remove_all(), ElementsAre(Pair("/busy", "busy")));
    EXPECT_EQ(mounts.specs(), (MountMap{{"/busy", native}}));
    EXPECT_THROW(mounts.remove("/free"), mp::MountNotFoundError);

    EXPECT_CALL(*busy, deactivate_impl(false));
    EXPECT_CALL(report, Call(MountMap{}));
    EXPECT_THAT(mounts.remove_all(), IsEmpty());
    EXPECT_TRUE(mounts.empty());
}

TEST_F(VirtualMachineMounts, activateAllKeepsFailedMountsAndRetriesOnNextActivate)
{
    auto logger_scope = mpt::MockLogger::inject(mpl::Level::warning);
    logger_scope.mock_logger->screen_logs(mpl::Level::warning);
    logger_scope.mock_logger->expect_log(mpl::Level::warning,
                                         R"(Failed to activate mount "/bad" in 'vm': boom)");

    auto* bad = add_inactive("/bad", native);
    auto* good = add_inactive("/good", native);
    EXPECT_CALL(*bad, activate_impl).WillOnce(Throw(std::runtime_error{"boom"}));
    EXPECT_CALL(*good, activate_impl);

    const auto result = mounts.activate_all(server);

    EXPECT_THAT(result.failed, ElementsAre(Pair("/bad", "boom")));
    EXPECT_FALSE(result.sshfs_missing);
    EXPECT_EQ(mounts.specs(), (MountMap{{"/bad", native}, {"/good", native}}));
    EXPECT_THAT(mounts.errors(), ElementsAre(Pair("/bad", "boom")));

    EXPECT_CALL(*bad, activate_impl);
    EXPECT_THAT(mounts.activate_all(server).failed, IsEmpty());
    EXPECT_THAT(mounts.errors(), IsEmpty());
}

TEST_F(VirtualMachineMounts, mountErrorClearedOnStopAndRemove)
{
    auto* bad = add_inactive("/bad", native);
    EXPECT_CALL(*bad, activate_impl).WillOnce(Throw(std::runtime_error{"boom"}));
    mounts.activate_all(server);
    EXPECT_THAT(mounts.errors(), ElementsAre(Pair("/bad", "boom")));

    mounts.stop_all();
    EXPECT_THAT(mounts.errors(), IsEmpty());

    EXPECT_CALL(*bad, activate_impl).WillOnce(Throw(std::runtime_error{"boom again"}));
    mounts.activate_all(server);
    EXPECT_THAT(mounts.errors(), ElementsAre(Pair("/bad", "boom again")));

    EXPECT_CALL(report, Call(MountMap{}));
    mounts.remove("/bad");
    EXPECT_THAT(mounts.errors(), IsEmpty());
}

TEST_F(VirtualMachineMounts, activateAllFailsWhenSourceRemovedAfterAddAndRecoversWhenRestored)
{
    const auto dir = source_dir.path().toStdString() + "/ephemeral";
    ASSERT_TRUE(QDir{}.mkpath(QString::fromStdString(dir)));
    const mp::VMMount ephemeral{dir, {}, {}, mp::VMMount::MountType::Native};

    auto* handler = add_inactive("/ephemeral", ephemeral);
    EXPECT_CALL(*handler, activate_impl).Times(0);
    ASSERT_TRUE(QDir{QString::fromStdString(dir)}.removeRecursively());

    const auto failed = mounts.activate_all(server);
    EXPECT_THAT(failed.failed, ElementsAre(Pair("/ephemeral", HasSubstr("does not exist"))));
    EXPECT_THAT(mounts.errors(), ElementsAre(Pair("/ephemeral", HasSubstr("does not exist"))));
    EXPECT_EQ(mounts.specs(), (MountMap{{"/ephemeral", ephemeral}}));

    ASSERT_TRUE(QDir{}.mkpath(QString::fromStdString(dir)));
    EXPECT_CALL(*handler, activate_impl);
    EXPECT_THAT(mounts.activate_all(server).failed, IsEmpty());
    EXPECT_THAT(mounts.errors(), IsEmpty());
}

TEST_F(VirtualMachineMounts, activateAllStopsAtSshfsMissing)
{
    auto logger_scope = mpt::MockLogger::inject(mpl::Level::warning);
    logger_scope.mock_logger->screen_logs(mpl::Level::warning);
    logger_scope.mock_logger->expect_log(
        mpl::Level::warning,
        R"(Stopping mount activation at "/t": sshfs is missing in 'vm')");

    auto* handler = add_inactive("/t", classic);
    EXPECT_CALL(*handler, activate_impl).WillOnce(Throw(mp::SSHFSMissingError{}));

    const auto result = mounts.activate_all(server);

    EXPECT_TRUE(result.sshfs_missing);
    EXPECT_THAT(result.failed, IsEmpty());
    EXPECT_EQ(mounts.specs(), (MountMap{{"/t", classic}}));
}

TEST_F(VirtualMachineMounts, replaceDestroysOldHandlersBeforeCreatingReplacements)
{
    auto* old = add_inactive("/t", native);

    {
        InSequence seq;
        EXPECT_CALL(*old, destroyed);
        expect_handler("/t", classic);
    }
    const MountMap restored{{"/t", classic}};
    EXPECT_CALL(report, Call(restored));

    mounts.replace(restored);
    EXPECT_EQ(mounts.specs(), restored);
}

TEST_F(VirtualMachineMounts, replaceKeepsUnchangedAndReplacesChangedMounts)
{
    auto logger_scope = mpt::MockLogger::inject(mpl::Level::info);
    logger_scope.mock_logger->screen_logs(mpl::Level::info);
    logger_scope.mock_logger->expect_log(mpl::Level::info,
                                         "Replaced mounts (removed: 2, added: 2)");

    add_inactive("/same", native);
    add_inactive("/changed", native);
    add_inactive("/gone", native);

    expect_handler("/changed", classic);
    expect_handler("/new", native);
    const MountMap target{{"/same", native}, {"/changed", classic}, {"/new", native}};
    EXPECT_CALL(report, Call(target));

    mounts.replace(target);
    EXPECT_EQ(mounts.specs(), target);
}

TEST_F(VirtualMachineMounts, replaceDoesNotReportWithoutChanges)
{
    add_inactive("/t", native);

    mounts.replace({{"/t", native}});
}

TEST_F(VirtualMachineMounts, stopAllForcesDeactivation)
{
    auto* handler = expect_handler("/t", native);
    EXPECT_CALL(report, Call(_));
    mounts.add("/t", native, server, /*activate=*/true);

    EXPECT_CALL(*handler, deactivate_impl(true));

    mounts.stop_all();
    EXPECT_EQ(mounts.specs(), (MountMap{{"/t", native}}));
}

TEST_F(VirtualMachineMounts, unloadClearsHandlersWithoutReporting)
{
    auto* handler = add_inactive("/t", native);
    EXPECT_CALL(*handler, destroyed);

    mounts.unload();
    EXPECT_TRUE(mounts.empty());
    EXPECT_THAT(mounts.specs(), IsEmpty());
}
} // namespace
