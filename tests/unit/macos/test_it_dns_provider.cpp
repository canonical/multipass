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

#include <shared/macos/dns_sd_provider.h>

#include <multipass/ip_address.h>

#include <arpa/inet.h>
#include <ifaddrs.h>
#include <net/if.h>
#include <netdb.h>
#include <netinet/in.h>

#include <memory>
#include <optional>
#include <set>
#include <stdexcept>
#include <string>
#include <string_view>

namespace mp = multipass;
namespace mpt = multipass::test;
using namespace testing;

namespace
{
// Resolves `name` to IPv4 addresses the way applications do (getaddrinfo), through the host's
// resolver. Names that do not resolve take mDNS's few seconds to fail.
std::set<std::string> resolve(const std::string& name)
{
    addrinfo hints{};
    hints.ai_family = AF_INET;
    addrinfo* results = nullptr;
    if (getaddrinfo(name.c_str(), nullptr, &hints, &results) != 0)
        return {};

    std::set<std::string> addresses;
    for (auto entry = results; entry; entry = entry->ai_next)
    {
        char text[INET_ADDRSTRLEN]{};
        const auto& address = reinterpret_cast<const sockaddr_in*>(entry->ai_addr)->sin_addr;
        addresses.insert(inet_ntop(AF_INET, &address, text, sizeof text));
    }
    freeaddrinfo(results);
    return addresses;
}

// The address with the given host part on a VM network, which exists while an instance runs.
std::optional<std::string> vm_network_address(std::uint32_t host_part)
{
    ifaddrs* raw = nullptr;
    if (getifaddrs(&raw) != 0)
        return std::nullopt;
    const std::unique_ptr<ifaddrs, decltype(&freeifaddrs)> interfaces{raw, &freeifaddrs};

    for (auto* it = interfaces.get(); it; it = it->ifa_next)
    {
        if (!it->ifa_addr || !it->ifa_netmask || it->ifa_addr->sa_family != AF_INET ||
            !(it->ifa_flags & IFF_UP) || !std::string_view{it->ifa_name}.starts_with("bridge"))
            continue;

        const auto ip = ntohl(reinterpret_cast<const sockaddr_in*>(it->ifa_addr)->sin_addr.s_addr);
        const auto mask = ntohl(
            reinterpret_cast<const sockaddr_in*>(it->ifa_netmask)->sin_addr.s_addr);
        return mp::IPAddress{(ip & mask) | (host_part & ~mask)}.as_string();
    }
    return std::nullopt;
}

#define VM_NETWORK_ADDRESS(variable, host_part)                                                    \
    const auto variable = vm_network_address(host_part);                                           \
    if (!variable)                                                                                 \
        GTEST_SKIP() << "Needs a VM network: run an instance";
} // namespace

// These publish records through the host's mDNSResponder.
TEST(DnsSdProvider_IntegrationTests, resolvesHostsThroughTheHostResolver)
{
    VM_NETWORK_ADDRESS(address, 241);
    mp::backend::DnsSdProvider dns;
    dns.set_host("probe", {mp::IPAddress{*address}});
    dns.start("Multipass-IT-Resolve.local");

    EXPECT_THAT(resolve("probe.multipass-it-resolve.local"), ElementsAre(*address));
    EXPECT_THAT(resolve("PROBE.Multipass-IT-Resolve.local"), ElementsAre(*address));
}

TEST(DnsSdProvider_IntegrationTests, replacesTheAddressesOfAHost)
{
    VM_NETWORK_ADDRESS(first, 242);
    VM_NETWORK_ADDRESS(second, 243);
    mp::backend::DnsSdProvider dns;
    dns.start("multipass-it-replace.local");
    dns.set_host("probe", {mp::IPAddress{*first}});
    ASSERT_THAT(resolve("probe.multipass-it-replace.local"), ElementsAre(*first));

    dns.set_host("probe", {mp::IPAddress{*second}});

    EXPECT_THAT(resolve("probe.multipass-it-replace.local"), ElementsAre(*second));
}

TEST(DnsSdProvider_IntegrationTests, stopsResolvingRemovedHosts)
{
    VM_NETWORK_ADDRESS(probe, 244);
    VM_NETWORK_ADDRESS(other, 245);
    mp::backend::DnsSdProvider dns;
    dns.start("multipass-it-remove.local");
    dns.set_host("probe", {mp::IPAddress{*probe}});
    dns.set_host("other", {mp::IPAddress{*other}});
    ASSERT_THAT(resolve("probe.multipass-it-remove.local"), Not(IsEmpty()));

    dns.remove_host("PROBE");

    EXPECT_THAT(resolve("probe.multipass-it-remove.local"), IsEmpty());
    EXPECT_THAT(resolve("other.multipass-it-remove.local"), ElementsAre(*other));
}

TEST(DnsSdProvider_IntegrationTests, unpublishesOnDestruction)
{
    VM_NETWORK_ADDRESS(address, 246);
    {
        mp::backend::DnsSdProvider dns;
        dns.set_host("probe", {mp::IPAddress{*address}});
        dns.start("multipass-it-destroy.local");
        ASSERT_THAT(resolve("probe.multipass-it-destroy.local"), Not(IsEmpty()));
    }

    EXPECT_THAT(resolve("probe.multipass-it-destroy.local"), IsEmpty());
}

TEST(DnsSdProvider_IntegrationTests, rejectsHostsOnNoVmNetwork)
{
    mp::backend::DnsSdProvider dns;
    dns.start("multipass-it-reject.local");

    MP_EXPECT_THROW_THAT(dns.set_host("probe", {mp::IPAddress{"10.99.0.42"}}),
                         std::runtime_error,
                         mpt::match_what(HasSubstr("no VM network")));
}
