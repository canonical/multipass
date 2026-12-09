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

#include "hyperv_test_utils.h"
#include "tests/unit/common.h"
#include "tests/unit/hcs/mock_hcn_api.h"

#include <hcs/api/hcn/hcn_api.h>
#include <hcs/api/hcn/hcn_create_endpoint_params.h>
#include <hcs/api/hcn/hcn_create_network_params.h>
#include <hcs/api/hcn/hcn_endpoint_info.h>
#include <hcs/api/hcn/hcn_wrapper.h>

#include <shared/windows/guid_formatter.h>

#include <combaseapi.h>
#include <computenetwork.h>
#include <winerror.h>

namespace mpt = multipass::test;
namespace hcn = multipass::hyperv::hcn;

using testing::DoAll;
using testing::ElementsAre;
using testing::Return;
using testing::StrictMock;

namespace multipass::test
{

using hcn::HCN;

struct HyperVHCNAPI_UnitTests : public ::testing::Test
{
    mpt::MockHCNAPI::GuardedMock mock_hcn_api_injection = mpt::MockHCNAPI::inject<StrictMock>();
    mpt::MockHCNAPI& mock_hcn_api = *mock_hcn_api_injection.first;

    // Sentinel values as mock API parameters. These handles are opaque handles and
    // they're not being dereferenced in any way -- only address values are compared.
    inline static auto mock_network_object = reinterpret_cast<HCN_NETWORK>(0xbadf00d);
    inline static auto mock_endpoint_object = reinterpret_cast<HCN_ENDPOINT>(0xbadcafe);

    // Generic error message for all tests, intended to be used for API calls returning
    // an "error_record".
    inline static wchar_t mock_error_msg[16] = L"It's a failure.";

    void expect_endpoint_query(wchar_t* endpoint_properties)
    {
        EXPECT_CALL(mock_hcn_api, HcnOpenEndpoint)
            .WillOnce(DoAll(
                [&](REFGUID id, PHCN_ENDPOINT endpoint, PWSTR* error_record) {
                    ASSERT_EQ("af3fb745-2f23-463c-8ded-443f876d9e81", fmt::to_string(id));
                    ASSERT_EQ(nullptr, *endpoint);
                    ASSERT_EQ(nullptr, *error_record);
                    *endpoint = mock_endpoint_object;
                },
                Return(NOERROR)));
        EXPECT_CALL(mock_hcn_api, HcnQueryEndpointProperties)
            .WillOnce(DoAll(
                [&, endpoint_properties](HCN_ENDPOINT endpoint,
                                         PCWSTR query,
                                         PWSTR* properties,
                                         PWSTR* error_record) {
                    ASSERT_EQ(mock_endpoint_object, endpoint);
                    ASSERT_STREQ(LR"({"SchemaVersion":{"Major":2,"Minor":0}})", query);
                    ASSERT_EQ(nullptr, *properties);
                    ASSERT_EQ(nullptr, *error_record);
                    *properties = endpoint_properties;
                },
                Return(NOERROR)));
        EXPECT_CALL(mock_hcn_api, HcnCloseEndpoint(mock_endpoint_object)).WillOnce(Return(NOERROR));
        EXPECT_CALL(mock_hcn_api, CoTaskMemFree(endpoint_properties));
    }

    void expect_network_query(wchar_t* network_properties)
    {
        EXPECT_CALL(mock_hcn_api, HcnOpenNetwork)
            .WillOnce(DoAll(
                [&](REFGUID id, PHCN_NETWORK network, PWSTR*) {
                    ASSERT_EQ("c08cb7b8-9b3c-408e-8e30-5e16a3aeb444", fmt::to_string(id));
                    *network = mock_network_object;
                },
                Return(NOERROR)));
        EXPECT_CALL(mock_hcn_api, HcnQueryNetworkProperties)
            .WillOnce(DoAll(
                [network_properties](HCN_NETWORK network, PCWSTR, PWSTR* properties, PWSTR*) {
                    ASSERT_EQ(mock_network_object, network);
                    *properties = network_properties;
                },
                Return(NOERROR)));
        EXPECT_CALL(mock_hcn_api, HcnCloseNetwork(mock_network_object)).WillOnce(Return(NOERROR));
        EXPECT_CALL(mock_hcn_api, CoTaskMemFree(network_properties));
    }
};

// ---------------------------------------------------------

/**
 * Success scenario: Everything goes as expected.
 */
TEST_F(HyperVHCNAPI_UnitTests, create_network_success_ics)
{
    { // Verify that the dependencies are called with right data.
        EXPECT_CALL(mock_hcn_api, HcnCreateNetwork)
            .WillOnce(DoAll(
                [&](REFGUID id, PCWSTR settings, PHCN_NETWORK network, PWSTR* error_record) {
                    constexpr auto expected_network_settings = LR"""(
                    {
                        "SchemaVersion": {
                            "Major": 2,
                            "Minor": 2
                        },
                        "Name": "multipass-hyperv-api-hcn-create-test",
                        "Type": "ICS",
                        "Ipams": [
                            {
                                "Type": "static",
                                "Subnets": [
                                    {
                                        "Policies": [],
                                        "Routes": [],
                                        "IpAddressPrefix": "172.50.224.0/20",
                                        "IpSubnets": null
                                    }
                                ]
                            }
                        ],
                        "Flags" : 0,
                        "Policies": []
                    }
                    )""";
                    ASSERT_NE(nullptr, network);
                    ASSERT_EQ(nullptr, *network);
                    ASSERT_NE(nullptr, error_record);
                    ASSERT_EQ(nullptr, *error_record);
                    const auto config_no_whitespace = trim_whitespace(settings);
                    const auto expected_no_whitespace = trim_whitespace(expected_network_settings);
                    ASSERT_STREQ(config_no_whitespace.c_str(), expected_no_whitespace.c_str());
                    ASSERT_EQ("b70c479d-f808-4053-aafa-705bc15b6d68", fmt::to_string(id));
                    *network = mock_network_object;
                },
                Return(NOERROR)));

        EXPECT_CALL(mock_hcn_api, HcnCloseNetwork)
            .WillOnce(
                DoAll([&](HCN_NETWORK n) { ASSERT_EQ(n, mock_network_object); }, Return(NOERROR)));
    }

    { // Verify the expected outcome.
        hcn::CreateNetworkParameters params{};
        params.name = "multipass-hyperv-api-hcn-create-test";
        params.guid = "{b70c479d-f808-4053-aafa-705bc15b6d68}";
        params.ipams = {
            hcn::HcnIpam{hcn::HcnIpamType::Static(), {hcn::HcnSubnet{"172.50.224.0/20"}}}};

        const auto& [status, status_msg] = HCN().create_network(params);
        ASSERT_TRUE(status.success());
        ASSERT_TRUE(status_msg.empty());
    }
}

// ---------------------------------------------------------

/**
 * Success scenario: Everything goes as expected.
 */
TEST_F(HyperVHCNAPI_UnitTests, create_network_success_transparent)
{
    { // Verify that the dependencies are called with right data.
        EXPECT_CALL(mock_hcn_api, HcnCreateNetwork)
            .WillOnce(DoAll(
                [&](REFGUID id, PCWSTR settings, PHCN_NETWORK network, PWSTR* error_record) {
                    constexpr auto expected_network_settings = LR"""(
                    {
                        "SchemaVersion": {
                            "Major": 2,
                            "Minor": 2
                        },
                        "Name": "multipass-hyperv-api-hcn-create-test",
                        "Type": "Transparent",
                        "Ipams": [
                        ],
                        "Flags" : 0,
                        "Policies": [
                         {
                            "Type": "NetAdapterName",
                            "Settings":
                            {
                                "NetworkAdapterName": "test adapter"
                            }
                        }
                        ]
                    }
                    )""";
                    ASSERT_NE(nullptr, network);
                    ASSERT_EQ(nullptr, *network);
                    ASSERT_NE(nullptr, error_record);
                    ASSERT_EQ(nullptr, *error_record);
                    const auto config_no_whitespace = trim_whitespace(settings);
                    const auto expected_no_whitespace = trim_whitespace(expected_network_settings);
                    ASSERT_STREQ(config_no_whitespace.c_str(), expected_no_whitespace.c_str());
                    ASSERT_EQ("b70c479d-f808-4053-aafa-705bc15b6d68", fmt::to_string(id));
                    *network = mock_network_object;
                },
                Return(NOERROR)));

        EXPECT_CALL(mock_hcn_api, HcnCloseNetwork)
            .WillOnce(
                DoAll([&](HCN_NETWORK n) { ASSERT_EQ(n, mock_network_object); }, Return(NOERROR)));
    }

    { // Verify the expected outcome.
        hcn::CreateNetworkParameters params{};
        params.type = hcn::HcnNetworkType::Transparent();
        params.name = "multipass-hyperv-api-hcn-create-test";
        params.guid = "{b70c479d-f808-4053-aafa-705bc15b6d68}";
        params.ipams = {};
        hcn::HcnNetworkPolicy policy{hcn::HcnNetworkPolicyType::NetAdapterName(),
                                     hcn::HcnNetworkPolicyNetAdapterName{"test adapter"}};
        params.policies.push_back(policy);

        const auto& [status, status_msg] = HCN().create_network(params);
        ASSERT_TRUE(status.success());
        ASSERT_TRUE(status_msg.empty());
    }
}

// ---------------------------------------------------------

/**
 * Success scenario: Everything goes as expected.
 */
TEST_F(HyperVHCNAPI_UnitTests, create_network_success_with_flags_multiple_policies)
{
    { // Verify that the dependencies are called with right data.
        EXPECT_CALL(mock_hcn_api, HcnCreateNetwork)
            .WillOnce(DoAll(
                [&](REFGUID id, PCWSTR settings, PHCN_NETWORK network, PWSTR* error_record) {
                    constexpr auto expected_network_settings = LR"""(
                    {
                        "SchemaVersion": {
                            "Major": 2,
                            "Minor": 2
                        },
                        "Name": "multipass-hyperv-api-hcn-create-test",
                        "Type": "Transparent",
                        "Ipams": [
                        ],
                        "Flags" : 10,
                        "Policies": [
                         {
                            "Type": "NetAdapterName",
                            "Settings":
                            {
                                "NetworkAdapterName": "test adapter"
                            }
                        },
                        {
                            "Type": "NetAdapterName",
                            "Settings":
                            {
                                "NetworkAdapterName": "test adapter"
                            }
                        }
                        ]
                    }
                    )""";
                    ASSERT_NE(nullptr, network);
                    ASSERT_EQ(nullptr, *network);
                    ASSERT_NE(nullptr, error_record);
                    ASSERT_EQ(nullptr, *error_record);
                    const auto config_no_whitespace = trim_whitespace(settings);
                    const auto expected_no_whitespace = trim_whitespace(expected_network_settings);
                    ASSERT_STREQ(config_no_whitespace.c_str(), expected_no_whitespace.c_str());
                    ASSERT_EQ("b70c479d-f808-4053-aafa-705bc15b6d68", fmt::to_string(id));
                    *network = mock_network_object;
                },
                Return(NOERROR)));

        EXPECT_CALL(mock_hcn_api, HcnCloseNetwork)
            .WillOnce(
                DoAll([&](HCN_NETWORK n) { ASSERT_EQ(n, mock_network_object); }, Return(NOERROR)));
    }

    { // Verify the expected outcome.
        hcn::CreateNetworkParameters params{};
        params.type = hcn::HcnNetworkType::Transparent();
        params.name = "multipass-hyperv-api-hcn-create-test";
        params.guid = "{b70c479d-f808-4053-aafa-705bc15b6d68}";
        params.ipams = {};
        params.flags = hcn::HcnNetworkFlags::enable_dhcp_server |
                       hcn::HcnNetworkFlags::enable_non_persistent;
        hcn::HcnNetworkPolicy policy{hcn::HcnNetworkPolicyType::NetAdapterName(),
                                     hcn::HcnNetworkPolicyNetAdapterName{"test adapter"}};
        params.policies.push_back(policy);
        params.policies.push_back(policy);

        const auto& [status, status_msg] = HCN().create_network(params);
        ASSERT_TRUE(status.success());
        ASSERT_TRUE(status_msg.empty());
    }
}

// ---------------------------------------------------------

/**
 * Success scenario: a network created with DNS settings includes the
 * "Dns" object in the generated configuration.
 */
TEST_F(HyperVHCNAPI_UnitTests, create_network_success_with_dns)
{
    { // Verify that the dependencies are called with right data.
        EXPECT_CALL(mock_hcn_api, HcnCreateNetwork)
            .WillOnce(DoAll(
                [&](REFGUID id, PCWSTR settings, PHCN_NETWORK network, PWSTR* error_record) {
                    constexpr auto expected_network_settings = LR"""(
                    {
                        "SchemaVersion": {
                            "Major": 2,
                            "Minor": 2
                        },
                        "Name": "multipass-hyperv-api-hcn-create-test",
                        "Type": "ICS",
                        "Ipams": [
                            {
                                "Type": "static",
                                "Subnets": [
                                    {
                                        "Policies": [],
                                        "Routes": [],
                                        "IpAddressPrefix": "172.50.224.0/20",
                                        "IpSubnets": null
                                    }
                                ]
                            }
                        ],
                        "Flags" : 0,
                        "Policies": [],
                        "Dns": {
                            "Domain": "mshome.net",
                            "Search": ["mshome.net","example.test"],
                            "ServerList": ["172.50.224.1"],
                            "Options": []
                        }
                    }
                    )""";
                    ASSERT_NE(nullptr, network);
                    ASSERT_EQ(nullptr, *network);
                    ASSERT_NE(nullptr, error_record);
                    ASSERT_EQ(nullptr, *error_record);
                    const auto config_no_whitespace = trim_whitespace(settings);
                    const auto expected_no_whitespace = trim_whitespace(expected_network_settings);
                    ASSERT_STREQ(config_no_whitespace.c_str(), expected_no_whitespace.c_str());
                    ASSERT_EQ("b70c479d-f808-4053-aafa-705bc15b6d68", fmt::to_string(id));
                    *network = mock_network_object;
                },
                Return(NOERROR)));

        EXPECT_CALL(mock_hcn_api, HcnCloseNetwork)
            .WillOnce(
                DoAll([&](HCN_NETWORK n) { ASSERT_EQ(n, mock_network_object); }, Return(NOERROR)));
    }

    { // Verify the expected outcome.
        hcn::CreateNetworkParameters params{};
        params.name = "multipass-hyperv-api-hcn-create-test";
        params.guid = "{b70c479d-f808-4053-aafa-705bc15b6d68}";
        params.ipams = {
            hcn::HcnIpam{hcn::HcnIpamType::Static(), {hcn::HcnSubnet{"172.50.224.0/20"}}}};
        params.dns = hcn::HcnDns{.domain = "mshome.net",
                                 .search = {"mshome.net", "example.test"},
                                 .server_list = {"172.50.224.1"},
                                 .options = {}};

        const auto& [status, status_msg] = HCN().create_network(params);
        ASSERT_TRUE(status.success());
        ASSERT_TRUE(status_msg.empty());
    }
}

// ---------------------------------------------------------

/**
 * Success scenario: Everything goes as expected.
 */
TEST_F(HyperVHCNAPI_UnitTests, create_network_success_multiple_ipams)
{
    { // Verify that the dependencies are called with right data.
        EXPECT_CALL(mock_hcn_api, HcnCreateNetwork)
            .WillOnce(DoAll(
                [&](REFGUID id, PCWSTR settings, PHCN_NETWORK network, PWSTR* error_record) {
                    constexpr auto expected_network_settings = LR"""(
                    {
                        "SchemaVersion": {
                            "Major": 2,
                            "Minor": 2
                        },
                        "Name": "multipass-hyperv-api-hcn-create-test",
                        "Type": "Transparent",
                        "Ipams": [
                            {
                                "Type": "static",
                                "Subnets": [
                                    {
                                        "Policies": [],
                                        "Routes": [
                                            {
                                                "NextHop": "10.0.0.1",
                                                "DestinationPrefix": "0.0.0.0/0",
                                                "Metric": 0
                                            }
                                        ],
                                        "IpAddressPrefix": "10.0.0.10/10",
                                        "IpSubnets": null
                                    }
                                ]
                            },
                             {
                                "Type": "DHCP",
                                "Subnets": []
                            }
                        ],
                        "Flags" : 0,
                        "Policies": []
                    }
                    )""";
                    ASSERT_NE(nullptr, network);
                    ASSERT_EQ(nullptr, *network);
                    ASSERT_NE(nullptr, error_record);
                    ASSERT_EQ(nullptr, *error_record);
                    const auto config_no_whitespace = trim_whitespace(settings);
                    const auto expected_no_whitespace = trim_whitespace(expected_network_settings);
                    ASSERT_STREQ(config_no_whitespace.c_str(), expected_no_whitespace.c_str());
                    ASSERT_EQ("b70c479d-f808-4053-aafa-705bc15b6d68", fmt::to_string(id));
                    *network = mock_network_object;
                },
                Return(NOERROR)));

        EXPECT_CALL(mock_hcn_api, HcnCloseNetwork)
            .WillOnce(
                DoAll([&](HCN_NETWORK n) { ASSERT_EQ(n, mock_network_object); }, Return(NOERROR)));
    }

    { // Verify the expected outcome.
        hcn::CreateNetworkParameters params{};
        params.type = hcn::HcnNetworkType::Transparent();
        params.name = "multipass-hyperv-api-hcn-create-test";
        params.guid = "{b70c479d-f808-4053-aafa-705bc15b6d68}";
        hcn::HcnIpam ipam1;
        ipam1.type = hcn::HcnIpamType::Static();
        ipam1.subnets.push_back(hcn::HcnSubnet{"10.0.0.10/10",
                                               {hcn::HcnRoute{.next_hop = "10.0.0.1",
                                                              .destination_prefix = "0.0.0.0/0",
                                                              .metric = 0}}});
        hcn::HcnIpam ipam2;
        ipam2.type = hcn::HcnIpamType::Dhcp();

        params.ipams.push_back(ipam1);
        params.ipams.push_back(ipam2);

        const auto& [status, status_msg] = HCN().create_network(params);
        ASSERT_TRUE(status.success());
        ASSERT_TRUE(status_msg.empty());
    }
}

// ---------------------------------------------------------

/**
 * Success scenario 2: HcnCloseNetwork returns an error.
 */
TEST_F(HyperVHCNAPI_UnitTests, create_network_close_network_failed)
{
    { // Verify that the dependencies are called with right data.
        EXPECT_CALL(mock_hcn_api, HcnCreateNetwork)
            .WillOnce(DoAll(
                [&](REFGUID id, PCWSTR settings, PHCN_NETWORK network, PWSTR* error_record) {
                    *network = mock_network_object;
                },
                Return(NOERROR)));

        EXPECT_CALL(mock_hcn_api, HcnCloseNetwork)
            .WillOnce(DoAll([&](HCN_NETWORK n) { ASSERT_EQ(n, mock_network_object); },
                            Return(E_POINTER)));
    }

    { // Verify the expected outcome.
        hcn::CreateNetworkParameters params{};
        params.name = "multipass-hyperv-api-hcn-create-test";
        params.guid = "{b70c479d-f808-4053-aafa-705bc15b6d68}";
        params.ipams = {
            hcn::HcnIpam{hcn::HcnIpamType::Static(), {hcn::HcnSubnet{"172.50.224.0/20"}}}};

        const auto& [success, error_msg] = HCN().create_network(params);
        ASSERT_TRUE(success.success());
        ASSERT_TRUE(error_msg.empty());
    }
}

// ---------------------------------------------------------

/**
 * Failure scenario 1: HcnCreateNetwork returns an error.
 */
TEST_F(HyperVHCNAPI_UnitTests, create_network_failed)
{
    { // Verify that the dependencies are called with right data.
        EXPECT_CALL(mock_hcn_api, HcnCreateNetwork)
            .WillOnce(DoAll(
                [&](REFGUID id, PCWSTR settings, PHCN_NETWORK network, PWSTR* error_record) {
                    *network = mock_network_object;
                    *error_record = mock_error_msg;
                },
                Return(E_POINTER)));

        EXPECT_CALL(mock_hcn_api, HcnCloseNetwork)
            .WillOnce(
                DoAll([&](HCN_NETWORK n) { ASSERT_EQ(n, mock_network_object); }, Return(NOERROR)));

        EXPECT_CALL(mock_hcn_api, CoTaskMemFree).WillOnce([&](void* ptr) {
            EXPECT_EQ(ptr, mock_error_msg);
        });
    }

    { // Verify the expected outcome.
        hcn::CreateNetworkParameters params{};
        params.name = "multipass-hyperv-api-hcn-create-test";
        params.guid = "{b70c479d-f808-4053-aafa-705bc15b6d68}";
        params.ipams = {
            hcn::HcnIpam{hcn::HcnIpamType::Static(), {hcn::HcnSubnet{"172.50.224.0/20"}}}};

        const auto& [status, error_msg] = HCN().create_network(params);
        ASSERT_FALSE(status.success());
        ASSERT_EQ(static_cast<HRESULT>(status), E_POINTER);
        ASSERT_FALSE(error_msg.empty());
        ASSERT_STREQ(error_msg.c_str(), mock_error_msg);
    }
}

// ---------------------------------------------------------

/**
 * Success scenario: Everything goes as expected.
 */
TEST_F(HyperVHCNAPI_UnitTests, delete_network_success)
{
    { // Verify that the dependencies are called with right data.
        EXPECT_CALL(mock_hcn_api, HcnDeleteNetwork)
            .WillOnce(DoAll(
                [&](REFGUID guid, PWSTR* error_record) {
                    ASSERT_EQ("af3fb745-2f23-463c-8ded-443f876d9e81", fmt::to_string(guid));
                    ASSERT_EQ(nullptr, *error_record);
                    ASSERT_NE(nullptr, error_record);
                },
                Return(NOERROR)));
    }

    { // Verify the expected outcome.
        const auto& [status,
                     error_msg] = HCN().delete_network("af3fb745-2f23-463c-8ded-443f876d9e81");
        ASSERT_TRUE(status.success());
        ASSERT_TRUE(error_msg.empty());
    }
}

// ---------------------------------------------------------

/**
 * Failure scenario: API call returns non-success
 */
TEST_F(HyperVHCNAPI_UnitTests, delete_network_failed)
{
    { // Verify that the dependencies are called with right data.
        EXPECT_CALL(mock_hcn_api, HcnDeleteNetwork)
            .WillOnce(DoAll(
                [&](REFGUID, PWSTR* error_record) {
                    ASSERT_EQ(nullptr, *error_record);
                    ASSERT_NE(nullptr, error_record);
                    *error_record = mock_error_msg;
                },
                Return(E_POINTER)));

        EXPECT_CALL(mock_hcn_api, CoTaskMemFree).WillOnce([&](void* ptr) {
            EXPECT_EQ(ptr, mock_error_msg);
        });
    }

    { // Verify the expected outcome.
        const auto& [status,
                     error_msg] = HCN().delete_network("af3fb745-2f23-463c-8ded-443f876d9e81");
        ASSERT_FALSE(status.success());
        ASSERT_FALSE(error_msg.empty());
        ASSERT_STREQ(error_msg.c_str(), mock_error_msg);
    }
}

// ---------------------------------------------------------

/**
 * Success scenario: Everything goes as expected.
 */
TEST_F(HyperVHCNAPI_UnitTests, create_endpoint_success)
{
    { // Verify that the dependencies are called with right data.
        EXPECT_CALL(mock_hcn_api, HcnCreateEndpoint)
            .WillOnce(DoAll(
                [&](HCN_NETWORK network,
                    REFGUID id,
                    PCWSTR settings,
                    PHCN_ENDPOINT endpoint,
                    PWSTR* error_record) {
                    constexpr auto expected_endpoint_settings = LR"""(
                    {
                        "SchemaVersion": {
                            "Major": 2,
                            "Minor": 16
                        },
                        "HostComputeNetwork": "b70c479d-f808-4053-aafa-705bc15b6d68",
                        "Policies": [
                        ],
                        "MacAddress": null,
                        "Name": null
                    })""";

                    ASSERT_NE(nullptr, network);
                    ASSERT_EQ(mock_network_object, network);
                    ASSERT_NE(nullptr, error_record);
                    ASSERT_EQ(nullptr, *error_record);
                    ASSERT_NE(nullptr, endpoint);
                    ASSERT_EQ(nullptr, *endpoint);
                    const auto config_no_whitespace = trim_whitespace(settings);
                    const auto expected_no_whitespace = trim_whitespace(expected_endpoint_settings);
                    ASSERT_STREQ(config_no_whitespace.c_str(), expected_no_whitespace.c_str());
                    ASSERT_EQ("77c27c1e-8204-437d-a7cc-fb4ce1614819", fmt::to_string(id));
                    *endpoint = mock_endpoint_object;
                },
                Return(NOERROR)));

        EXPECT_CALL(mock_hcn_api, HcnCloseEndpoint)
            .WillOnce(DoAll([&](HCN_ENDPOINT n) { ASSERT_EQ(n, mock_endpoint_object); },
                            Return(NOERROR)));

        EXPECT_CALL(mock_hcn_api, HcnOpenNetwork)
            .WillOnce(DoAll(
                [&](REFGUID id, PHCN_NETWORK network, PWSTR* error_record) {
                    ASSERT_EQ("b70c479d-f808-4053-aafa-705bc15b6d68", fmt::to_string(id));
                    ASSERT_NE(nullptr, network);
                    ASSERT_EQ(nullptr, *network);
                    ASSERT_NE(nullptr, error_record);
                    ASSERT_EQ(nullptr, *error_record);
                    *network = mock_network_object;
                },
                Return(NOERROR)));

        EXPECT_CALL(mock_hcn_api, HcnCloseNetwork)
            .WillOnce(
                DoAll([&](HCN_NETWORK n) { ASSERT_EQ(n, mock_network_object); }, Return(NOERROR)));
    }

    { // Verify the expected outcome.
        hcn::CreateEndpointParameters params{};
        params.endpoint_guid = "77c27c1e-8204-437d-a7cc-fb4ce1614819";
        params.network_guid = "b70c479d-f808-4053-aafa-705bc15b6d68";

        const auto& [status, error_msg] = HCN().create_endpoint(params);
        ASSERT_TRUE(status.success());
        ASSERT_TRUE(error_msg.empty());
    }
}

// ---------------------------------------------------------

/**
 * Failure scenario: internal open_network call fails.
 */
TEST_F(HyperVHCNAPI_UnitTests, create_endpoint_open_network_failed)
{
    { // Verify that the dependencies are called with right data.
        EXPECT_CALL(mock_hcn_api, HcnOpenNetwork).WillOnce(Return(E_POINTER));
    }

    { // Verify the expected outcome.
        hcn::CreateEndpointParameters params{};
        params.endpoint_guid = "77c27c1e-8204-437d-a7cc-fb4ce1614819";
        params.network_guid = "b70c479d-f808-4053-aafa-705bc15b6d68";

        const auto& [status, error_msg] = HCN().create_endpoint(params);
        ASSERT_FALSE(status.success());
        ASSERT_EQ(E_POINTER, static_cast<HRESULT>(status));
        ASSERT_TRUE(error_msg.empty());
    }
}

// ---------------------------------------------------------

TEST_F(HyperVHCNAPI_UnitTests, create_endpoint_failure)
{
    { // Verify that the dependencies are called with right data.
        EXPECT_CALL(mock_hcn_api, HcnCreateEndpoint)
            .WillOnce(DoAll(
                [&](HCN_NETWORK network,
                    REFGUID id,
                    PCWSTR settings,
                    PHCN_ENDPOINT endpoint,
                    PWSTR* error_record) {
                    constexpr auto expected_endpoint_settings = LR"""(
                    {
                        "SchemaVersion": {
                            "Major": 2,
                            "Minor": 16
                        },
                        "HostComputeNetwork": "b70c479d-f808-4053-aafa-705bc15b6d68",
                        "Policies": [
                        ],
                        "MacAddress": null,
                        "Name": null
                    })""";

                    ASSERT_EQ(mock_network_object, network);
                    ASSERT_NE(nullptr, error_record);
                    const auto config_no_whitespace = trim_whitespace(settings);
                    const auto expected_no_whitespace = trim_whitespace(expected_endpoint_settings);
                    ASSERT_STREQ(config_no_whitespace.c_str(), expected_no_whitespace.c_str());
                    ASSERT_EQ("77c27c1e-8204-437d-a7cc-fb4ce1614819", fmt::to_string(id));
                    *endpoint = mock_endpoint_object;
                    *error_record = mock_error_msg;
                },
                Return(E_POINTER)));

        EXPECT_CALL(mock_hcn_api, HcnCloseEndpoint)
            .WillOnce(DoAll([&](HCN_ENDPOINT n) { ASSERT_EQ(n, mock_endpoint_object); },
                            Return(NOERROR)));

        EXPECT_CALL(mock_hcn_api, HcnOpenNetwork)
            .WillOnce(DoAll(
                [&](REFGUID id, PHCN_NETWORK network, PWSTR* error_record) {
                    ASSERT_EQ("b70c479d-f808-4053-aafa-705bc15b6d68", fmt::to_string(id));
                    ASSERT_NE(nullptr, error_record);
                    ASSERT_EQ(nullptr, *error_record);
                    *network = mock_network_object;
                },
                Return(NOERROR)));

        EXPECT_CALL(mock_hcn_api, HcnCloseNetwork)
            .WillOnce(
                DoAll([&](HCN_NETWORK n) { ASSERT_EQ(n, mock_network_object); }, Return(NOERROR)));

        EXPECT_CALL(mock_hcn_api, CoTaskMemFree).WillOnce([](const void* ptr) {
            ASSERT_EQ(ptr, mock_error_msg);
        });
    }

    { // Verify the expected outcome.
        hcn::CreateEndpointParameters params{};
        params.endpoint_guid = "77c27c1e-8204-437d-a7cc-fb4ce1614819";
        params.network_guid = "b70c479d-f808-4053-aafa-705bc15b6d68";

        const auto& [status, error_msg] = HCN().create_endpoint(params);
        ASSERT_FALSE(status.success());
        ASSERT_FALSE(error_msg.empty());
        ASSERT_STREQ(error_msg.c_str(), mock_error_msg);
    }
}

// ---------------------------------------------------------

/**
 * Success scenario: Everything goes as expected.
 */
TEST_F(HyperVHCNAPI_UnitTests, delete_endpoint_success)
{
    { // Verify that the dependencies are called with right data.
        EXPECT_CALL(mock_hcn_api, HcnDeleteEndpoint)
            .WillOnce(DoAll(
                [&](REFGUID guid, PWSTR* error_record) {
                    ASSERT_EQ("af3fb745-2f23-463c-8ded-443f876d9e81", fmt::to_string(guid));
                    ASSERT_EQ(nullptr, *error_record);
                    ASSERT_NE(nullptr, error_record);
                },
                Return(NOERROR)));
    }

    { // Verify the expected outcome.
        const auto& [status,
                     error_msg] = HCN().delete_endpoint("af3fb745-2f23-463c-8ded-443f876d9e81");
        ASSERT_TRUE(status.success());
        ASSERT_TRUE(error_msg.empty());
    }
}

// ---------------------------------------------------------

/**
 * Success scenario: Everything goes as expected.
 */
TEST_F(HyperVHCNAPI_UnitTests, delete_endpoint_failure)
{
    { // Verify that the dependencies are called with right data.
        EXPECT_CALL(mock_hcn_api, HcnDeleteEndpoint)
            .WillOnce(DoAll([&](REFGUID, PWSTR* error_record) { *error_record = mock_error_msg; },
                            Return(E_POINTER)));

        EXPECT_CALL(mock_hcn_api, CoTaskMemFree).WillOnce([](const void* ptr) {
            ASSERT_EQ(ptr, mock_error_msg);
        });
    }

    { // Verify the expected outcome.
        const auto& [status,
                     error_msg] = HCN().delete_endpoint("af3fb745-2f23-463c-8ded-443f876d9e81");
        ASSERT_FALSE(status.success());
        ASSERT_FALSE(error_msg.empty());
        ASSERT_STREQ(error_msg.c_str(), mock_error_msg);
    }
}

// ---------------------------------------------------------

TEST_F(HyperVHCNAPI_UnitTests, query_endpoint_success)
{
    static wchar_t endpoint_properties[] =
        LR"({"HostComputeNetwork":"c08cb7b8-9b3c-408e-8e30-5e16a3aeb444","MacAddress":"52-54-00-E9-36-7E","IpConfigurations":[{"IpAddress":"172.20.1.2","PrefixLength":20},{"IpAddress":"fe80::1","PrefixLength":64}],"Dns":{"Domain":"multipass.test","Search":["multipass.test","example.test"],"ServerList":["172.20.1.1"]}})";

    expect_endpoint_query(endpoint_properties);

    hcn::HcnEndpointInfo endpoint_info;
    const auto result = HCN().query_endpoint("af3fb745-2f23-463c-8ded-443f876d9e81", endpoint_info);

    ASSERT_TRUE(result);
    EXPECT_EQ(endpoint_info.guid, "af3fb745-2f23-463c-8ded-443f876d9e81");
    EXPECT_EQ(endpoint_info.network_guid, "c08cb7b8-9b3c-408e-8e30-5e16a3aeb444");
    ASSERT_TRUE(endpoint_info.dns);
    EXPECT_EQ(endpoint_info.dns->domain, "multipass.test");
    EXPECT_THAT(endpoint_info.dns->search, ElementsAre("multipass.test", "example.test"));
    EXPECT_THAT(endpoint_info.dns->server_list, ElementsAre("172.20.1.1"));
    ASSERT_TRUE(endpoint_info.mac_address);
    EXPECT_EQ(*endpoint_info.mac_address, "52-54-00-E9-36-7E");
    ASSERT_EQ(endpoint_info.ip_addresses.size(), 2);
    EXPECT_EQ(endpoint_info.ip_addresses[0], "172.20.1.2");
    EXPECT_EQ(endpoint_info.ip_addresses[1], "fe80::1");
}

TEST_F(HyperVHCNAPI_UnitTests, query_endpoint_open_failure)
{
    EXPECT_CALL(mock_hcn_api, HcnOpenEndpoint)
        .WillOnce(DoAll(
            [&](REFGUID, PHCN_ENDPOINT, PWSTR* error_record) { *error_record = mock_error_msg; },
            Return(E_POINTER)));
    EXPECT_CALL(mock_hcn_api, CoTaskMemFree(mock_error_msg));

    hcn::HcnEndpointInfo endpoint_info;
    const auto result = HCN().query_endpoint("af3fb745-2f23-463c-8ded-443f876d9e81", endpoint_info);

    EXPECT_FALSE(result);
    EXPECT_EQ(static_cast<HRESULT>(result.code), E_POINTER);
    EXPECT_STREQ(result.status_msg.c_str(), mock_error_msg);
}

TEST_F(HyperVHCNAPI_UnitTests, query_endpoint_query_failure)
{
    EXPECT_CALL(mock_hcn_api, HcnOpenEndpoint)
        .WillOnce(DoAll(
            [&](REFGUID, PHCN_ENDPOINT endpoint, PWSTR*) { *endpoint = mock_endpoint_object; },
            Return(NOERROR)));
    EXPECT_CALL(mock_hcn_api, HcnQueryEndpointProperties)
        .WillOnce(DoAll(
            [&](HCN_ENDPOINT, PCWSTR, PWSTR*, PWSTR* error_record) {
                *error_record = mock_error_msg;
            },
            Return(E_POINTER)));
    EXPECT_CALL(mock_hcn_api, HcnCloseEndpoint(mock_endpoint_object)).WillOnce(Return(NOERROR));
    EXPECT_CALL(mock_hcn_api, CoTaskMemFree(mock_error_msg));

    hcn::HcnEndpointInfo endpoint_info;
    const auto result = HCN().query_endpoint("af3fb745-2f23-463c-8ded-443f876d9e81", endpoint_info);

    EXPECT_FALSE(result);
    EXPECT_EQ(static_cast<HRESULT>(result.code), E_POINTER);
    EXPECT_STREQ(result.status_msg.c_str(), mock_error_msg);
}

TEST_F(HyperVHCNAPI_UnitTests, query_endpoint_accepts_unassigned_ip)
{
    static wchar_t endpoint_properties[] = LR"({"ID":"af3fb745-2f23-463c-8ded-443f876d9e81"})";

    expect_endpoint_query(endpoint_properties);

    hcn::HcnEndpointInfo endpoint_info;
    const auto result = HCN().query_endpoint("af3fb745-2f23-463c-8ded-443f876d9e81", endpoint_info);

    EXPECT_TRUE(result);
    EXPECT_TRUE(endpoint_info.ip_addresses.empty());
}

TEST_F(HyperVHCNAPI_UnitTests, query_endpoint_merges_flattened_ip_configuration)
{
    static wchar_t endpoint_properties[] =
        LR"({"ID":"af3fb745-2f23-463c-8ded-443f876d9e81","IpConfigurations":[{"IpAddress":"fe80::1","PrefixLength":64}],"IPAddress":"172.20.1.2","PrefixLength":20})";

    expect_endpoint_query(endpoint_properties);

    hcn::HcnEndpointInfo endpoint_info;
    const auto result = HCN().query_endpoint("af3fb745-2f23-463c-8ded-443f876d9e81", endpoint_info);

    ASSERT_TRUE(result);
    ASSERT_EQ(endpoint_info.ip_addresses.size(), 2);
    EXPECT_EQ(endpoint_info.ip_addresses[0], "fe80::1");
    EXPECT_EQ(endpoint_info.ip_addresses[1], "172.20.1.2");
}

TEST_F(HyperVHCNAPI_UnitTests, query_network_reads_host_interface_guid)
{
    static wchar_t network_properties[] =
        LR"({"Name":"Default Switch","Type":"ICS","Resources":{"Allocators":[{"Tag":"ICS","PrivateInterfaceGUID":"11111111-2222-3333-4444-555555555555"},{"Tag":"Host Vnic","InterfaceGuid":"99F4AB49-031B-48CE-B1E3-69068EBEEA09"}]}})";

    expect_network_query(network_properties);

    hcn::HcnNetworkInfo network_info;
    const auto result = HCN().query_network("c08cb7b8-9b3c-408e-8e30-5e16a3aeb444", network_info);

    ASSERT_TRUE(result);
    EXPECT_EQ(network_info.name, "Default Switch");
    ASSERT_TRUE(network_info.host_interface_guid);
    EXPECT_EQ(*network_info.host_interface_guid, "99F4AB49-031B-48CE-B1E3-69068EBEEA09");
}

TEST_F(HyperVHCNAPI_UnitTests, query_network_without_host_vnic)
{
    static wchar_t network_properties[] =
        LR"({"Name":"mpupgtsw0","Type":"Private","Resources":{"AllocationOrder":0}})";

    expect_network_query(network_properties);

    hcn::HcnNetworkInfo network_info;
    const auto result = HCN().query_network("c08cb7b8-9b3c-408e-8e30-5e16a3aeb444", network_info);

    ASSERT_TRUE(result);
    EXPECT_FALSE(network_info.host_interface_guid);
}

TEST_F(HyperVHCNAPI_UnitTests, query_network_reads_flattened_dns)
{
    static wchar_t network_properties[] =
        LR"({"Name":"mpdns","Type":"ICS","DNSDomain":"mshome.net","DNSSuffix":"mshome.net,example.test","DNSServerList":"172.50.224.1,172.50.224.2"})";

    expect_network_query(network_properties);

    hcn::HcnNetworkInfo network_info;
    const auto result = HCN().query_network("c08cb7b8-9b3c-408e-8e30-5e16a3aeb444", network_info);

    ASSERT_TRUE(result);
    ASSERT_TRUE(network_info.dns);
    EXPECT_EQ(network_info.dns->domain, "mshome.net");
    EXPECT_THAT(network_info.dns->search, testing::ElementsAre("mshome.net", "example.test"));
    EXPECT_THAT(network_info.dns->server_list,
                testing::ElementsAre("172.50.224.1", "172.50.224.2"));
}

TEST_F(HyperVHCNAPI_UnitTests, query_network_reads_empty_dns_fields_as_empty_lists)
{
    static wchar_t network_properties[] =
        LR"({"Name":"mpdns","Type":"ICS","DNSDomain":"mshome.net","DNSSuffix":"","DNSServerList":""})";

    expect_network_query(network_properties);

    hcn::HcnNetworkInfo network_info;
    const auto result = HCN().query_network("c08cb7b8-9b3c-408e-8e30-5e16a3aeb444", network_info);

    ASSERT_TRUE(result);
    ASSERT_TRUE(network_info.dns);
    EXPECT_EQ(network_info.dns->domain, "mshome.net");
    EXPECT_TRUE(network_info.dns->search.empty());
    EXPECT_TRUE(network_info.dns->server_list.empty());
}

TEST_F(HyperVHCNAPI_UnitTests, query_network_without_dns)
{
    static wchar_t network_properties[] = LR"({"Name":"mpdns","Type":"ICS"})";

    expect_network_query(network_properties);

    hcn::HcnNetworkInfo network_info;
    const auto result = HCN().query_network("c08cb7b8-9b3c-408e-8e30-5e16a3aeb444", network_info);

    ASSERT_TRUE(result);
    EXPECT_FALSE(network_info.dns);
}

TEST(HcnEndpointInfo, rejects_malformed_ip_configurations)
{
    const auto endpoint_properties = boost::json::parse(R"({"IpConfigurations":"invalid"})");

    EXPECT_ANY_THROW(boost::json::value_to<hcn::HcnEndpointInfo>(endpoint_properties));
}

TEST(HcnEndpointInfo, rejects_malformed_mac_address)
{
    const auto endpoint_properties = boost::json::parse(R"({"MacAddress":42})");

    EXPECT_ANY_THROW(boost::json::value_to<hcn::HcnEndpointInfo>(endpoint_properties));
}

} // namespace multipass::test
