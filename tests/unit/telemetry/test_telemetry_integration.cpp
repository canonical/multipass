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

#include <tests/unit/common.h>
#include <tests/unit/fake_rpc_fixture.h>
#include <tests/unit/telemetry/mock_telemetry_consent_store.h>

#include <src/daemon/daemon.h>

#include <multipass/telemetry/telemetry_service.h>

using namespace testing;

namespace multipass::test
{

namespace
{

struct TestTelemetryIntegration : public FakeRpcFixture
{
    TestTelemetryIntegration() : daemon{make_daemon()}
    {
    }

    void enrich_config(DaemonConfigBuilder& builder) override
    {
        auto consent_store_ptr = std::make_unique<StrictMock<MockTelemetryConsentStore>>();
        consent_store = consent_store_ptr.get();

        builder.telemetry_service = std::make_unique<TelemetryService>(
            std::move(consent_store_ptr));
    }

    StrictMock<MockTelemetryConsentStore>* consent_store = nullptr;
    std::unique_ptr<Daemon> daemon;
};

struct TestGetTelemetryConsent
    : public TestTelemetryIntegration,
      public WithParamInterface<std::pair<std::optional<bool>, GetTelemetryConsentReply::Consent>>
{
};

INSTANTIATE_TEST_SUITE_P(TestTelemetryIntegration,
                         TestGetTelemetryConsent,
                         Values(std::make_pair(std::nullopt, GetTelemetryConsentReply::UNKNOWN),
                                std::make_pair(true, GetTelemetryConsentReply::ALLOWED),
                                std::make_pair(false, GetTelemetryConsentReply::DENIED)));

struct TestSetTelemetryConsent : public TestTelemetryIntegration, public WithParamInterface<bool>
{
};

INSTANTIATE_TEST_SUITE_P(TestTelemetryIntegration, TestSetTelemetryConsent, Bool());

} // namespace

TEST_P(TestGetTelemetryConsent, readsConsentFromStore)
{
    const auto& [stored, expected] = GetParam();
    EXPECT_CALL(*consent_store, get()).WillOnce(Return(stored));

    auto reply = GetTelemetryConsentReply{};
    EXPECT_TRUE(
        call_rpc(&Rpc::Stub::get_telemetry_consent, GetTelemetryConsentRequest{}, reply).ok());
    EXPECT_EQ(reply.consent(), expected);
}

TEST_P(TestSetTelemetryConsent, writesConsentToStore)
{
    EXPECT_CALL(*consent_store, set(GetParam())).Times(1);

    auto request = SetTelemetryConsentRequest{};
    request.set_consent(GetParam());
    auto reply = SetTelemetryConsentReply{};
    EXPECT_TRUE(call_rpc(&Rpc::Stub::set_telemetry_consent, request, reply).ok());
}

TEST_F(TestTelemetryIntegration, previewDoesNotTouchStore)
{
    auto reply = PreviewTelemetryReply{};
    EXPECT_TRUE(call_rpc(&Rpc::Stub::preview_telemetry, PreviewTelemetryRequest{}, reply).ok());
    EXPECT_FALSE(reply.preview().empty());
}

TEST_F(TestTelemetryIntegration, getTelemetryConsentFailsWhenStoreFails)
{
    EXPECT_CALL(*consent_store, get()).WillOnce(Throw(std::runtime_error{"store failure"}));

    auto reply = GetTelemetryConsentReply{};
    const auto status = call_rpc(&Rpc::Stub::get_telemetry_consent,
                                 GetTelemetryConsentRequest{},
                                 reply);
    EXPECT_EQ(status.error_code(), grpc::StatusCode::FAILED_PRECONDITION);
    EXPECT_EQ(status.error_message(), "store failure");
}

TEST_F(TestTelemetryIntegration, setTelemetryConsentFailsWhenStoreFails)
{
    EXPECT_CALL(*consent_store, set(_)).WillOnce(Throw(std::runtime_error{"store failure"}));

    auto reply = SetTelemetryConsentReply{};
    const auto status = call_rpc(&Rpc::Stub::set_telemetry_consent,
                                 SetTelemetryConsentRequest{},
                                 reply);
    EXPECT_EQ(status.error_code(), grpc::StatusCode::FAILED_PRECONDITION);
    EXPECT_EQ(status.error_message(), "store failure");
}

TEST_F(TestTelemetryIntegration, unauthenticatedClientNeverReachesStore)
{
    is_authenticated = false;

    EXPECT_CALL(*consent_store, get()).Times(0);
    EXPECT_CALL(*consent_store, set(_)).Times(0);

    auto get_reply = GetTelemetryConsentReply{};
    auto set_reply = SetTelemetryConsentReply{};
    auto preview_reply = PreviewTelemetryReply{};

    EXPECT_EQ(call_rpc(&Rpc::Stub::get_telemetry_consent, GetTelemetryConsentRequest{}, get_reply)
                  .error_code(),
              grpc::StatusCode::UNAUTHENTICATED);
    EXPECT_EQ(call_rpc(&Rpc::Stub::set_telemetry_consent, SetTelemetryConsentRequest{}, set_reply)
                  .error_code(),
              grpc::StatusCode::UNAUTHENTICATED);
    EXPECT_EQ(call_rpc(&Rpc::Stub::preview_telemetry, PreviewTelemetryRequest{}, preview_reply)
                  .error_code(),
              grpc::StatusCode::UNAUTHENTICATED);
}

} // namespace multipass::test
