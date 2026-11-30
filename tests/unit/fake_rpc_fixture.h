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

#include "disabled_update_prompt.h"
#include "mock_cert_provider.h"
#include "mock_cert_store.h"
#include "mock_permission_utils.h"
#include "mock_platform.h"
#include "mock_utils.h"
#include "stub_availability_zone_manager.h"
#include "stub_image_host.h"
#include "stub_logger.h"
#include "stub_ssh_key_provider.h"
#include "stub_virtual_machine_factory.h"
#include "stub_vm_image_vault.h"

#include <multipass/cert_provider.h>
#include <multipass/constants.h>
#include <src/daemon/daemon.h>
#include <src/daemon/daemon_config.h>

#include <gmock/gmock.h>
#include <grpcpp/grpcpp.h>
#include <gtest/gtest.h>

#include <memory>
#include <string>

namespace multipass::test
{

class FakeRpcFixture : public ::testing::Test
{
protected:
    FakeRpcFixture()
    {
    }

    std::unique_ptr<Daemon> make_daemon()
    {
        auto cert_store_ptr = std::make_unique<NiceMock<MockCertStore>>();
        ON_CALL(*cert_store_ptr, verify_cert(_)).WillByDefault(ReturnPointee(&is_authenticated));

        auto az_manager_ptr = std::make_unique<StubAvailabilityZoneManager>();
        auto& az_manager = *az_manager_ptr;

        auto config_builder = DaemonConfigBuilder{};

        config_builder.server_address = server_address;
        config_builder.cert_provider = std::make_unique<NiceMock<MockCertProvider>>();
        config_builder.client_cert_store = std::move(cert_store_ptr);
        config_builder.vault = std::make_unique<StubVMImageVault>();
        config_builder.az_manager = std::move(az_manager_ptr);
        config_builder.factory = std::make_unique<StubVirtualMachineFactory>(az_manager);
        config_builder.image_hosts.push_back(std::make_unique<StubVMImageHost>());
        config_builder.ssh_key_provider = std::make_unique<StubSSHKeyProvider>();
        config_builder.logger = std::make_unique<StubLogger>();
        config_builder.update_prompt = std::make_unique<DisabledUpdatePrompt>();

        enrich_config(config_builder);

        return std::make_unique<Daemon>(config_builder.build());
    }

    template <typename Method, typename Request, typename Reply>
    grpc::Status call_rpc(Method rpc_method, const Request& request, Reply& reply)
    {
        auto opts = grpc::SslCredentialsOptions{};
        opts.pem_root_certs = root_cert;
        opts.pem_cert_chain = cert;
        opts.pem_private_key = key;

        auto channel_args = grpc::ChannelArguments{};
        channel_args.SetString(GRPC_ARG_DEFAULT_AUTHORITY, "localhost");

        auto fake_client = Rpc::Stub{grpc::CreateCustomChannel(server_address,
                                                               grpc::SslCredentials(opts),
                                                               std::move(channel_args))};

        auto context = grpc::ClientContext{};
        return (fake_client.*rpc_method)(&context, request, &reply);
    }

    virtual void enrich_config(DaemonConfigBuilder&)
    {
    }

    bool is_authenticated = true;

private:
    const MockPlatform::GuardedMock platform_attr = MockPlatform::inject<NiceMock>();
    const MockUtils::GuardedMock utils_attr = MockUtils::inject<NiceMock>();
    const MockPermissionUtils::GuardedMock permission_utils_attr =
        MockPermissionUtils::inject<NiceMock>();

#ifdef MULTIPASS_PLATFORM_WINDOWS
    std::string server_address{default_grpc_server_tcp_listen_address};
#else
    std::string server_address{"unix:/tmp/test-multipassd.socket"};
#endif
};

} // namespace multipass::test
