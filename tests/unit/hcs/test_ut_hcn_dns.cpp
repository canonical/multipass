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

#include "tests/unit/common.h"
#include "tests/unit/hcs/hyperv_test_utils.h"

#include <hcs/api/hcn/hcn_dns.h>

#include <boost/json.hpp>

namespace hcn = multipass::hyperv::hcn;

namespace multipass::test
{

using uut_t = hcn::HcnDns;

struct HyperVHCNDns_UnitTests : public ::testing::Test
{
};

// ---------------------------------------------------------

/**
 * Success scenario: Everything goes as expected.
 */
TEST_F(HyperVHCNDns_UnitTests, format_narrow)
{
    uut_t uut;
    uut.domain = "mshome.net";
    uut.search = {"mshome.net", "example.test"};
    uut.server_list = {"192.168.1.1", "192.168.1.2"};
    uut.options = {"ndots:1"};
    const auto result = fmt::to_string(uut);
    constexpr auto expected_result = R"json(
        {
            "Domain": "mshome.net",
            "Search": ["mshome.net","example.test"],
            "ServerList": ["192.168.1.1","192.168.1.2"],
            "Options": ["ndots:1"]
        })json";

    const auto result_nws = trim_whitespace(result.c_str());
    const auto expected_nws = trim_whitespace(expected_result);

    EXPECT_STREQ(result_nws.c_str(), expected_nws.c_str());
}

// ---------------------------------------------------------

/**
 * Success scenario: Everything goes as expected.
 */
TEST_F(HyperVHCNDns_UnitTests, format_wide)
{
    uut_t uut;
    uut.domain = "mshome.net";
    uut.search = {"mshome.net", "example.test"};
    uut.server_list = {"192.168.1.1", "192.168.1.2"};
    uut.options = {"ndots:1"};
    const auto result = fmt::to_wstring(uut);
    constexpr auto expected_result = LR"json(
        {
            "Domain": "mshome.net",
            "Search": ["mshome.net","example.test"],
            "ServerList": ["192.168.1.1","192.168.1.2"],
            "Options": ["ndots:1"]
        })json";

    const auto result_nws = trim_whitespace(result.c_str());
    const auto expected_nws = trim_whitespace(expected_result);

    EXPECT_STREQ(result_nws.c_str(), expected_nws.c_str());
}

// ---------------------------------------------------------

/**
 * Success scenario: empty lists render as empty JSON arrays.
 */
TEST_F(HyperVHCNDns_UnitTests, format_empty_lists)
{
    uut_t uut;
    uut.domain = "mshome.net";
    const auto result = fmt::to_string(uut);
    constexpr auto expected_result = R"json(
        {
            "Domain": "mshome.net",
            "Search": [],
            "ServerList": [],
            "Options": []
        })json";

    const auto result_nws = trim_whitespace(result.c_str());
    const auto expected_nws = trim_whitespace(expected_result);

    EXPECT_STREQ(result_nws.c_str(), expected_nws.c_str());
}

// ---------------------------------------------------------

TEST_F(HyperVHCNDns_UnitTests, json_round_trip_and_missing_fields)
{
    const uut_t original{.domain = "mshome.net",
                         .search = {"mshome.net", "example.test"},
                         .server_list = {"192.168.1.1"},
                         .options = {"ndots:1"}};

    const auto json = boost::json::value_from(original);
    const auto parsed = boost::json::value_to<uut_t>(json);

    EXPECT_EQ(parsed.domain, original.domain);
    EXPECT_EQ(parsed.search, original.search);
    EXPECT_EQ(parsed.server_list, original.server_list);
    EXPECT_EQ(parsed.options, original.options);

    const auto partial = boost::json::value_to<uut_t>(boost::json::parse(R"({"Domain":"corp"})"));
    EXPECT_EQ(partial.domain, "corp");
    EXPECT_TRUE(partial.search.empty());
    EXPECT_TRUE(partial.server_list.empty());
    EXPECT_TRUE(partial.options.empty());
}

} // namespace multipass::test
