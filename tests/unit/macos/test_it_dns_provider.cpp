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

#include <fmt/format.h>

#include <arpa/inet.h>
#include <netdb.h>

#include <chrono>
#include <set>
#include <string>
#include <thread>

namespace mp = multipass;
using namespace testing;

namespace
{
// Resolves `name` to IPv4 addresses the way applications do (getaddrinfo), through the host's
// resolver, asking for `family` with `flags`. Names that do not resolve take mDNS's few seconds to
// fail.
std::set<std::string> resolve(const std::string& name, int family = AF_INET, int flags = 0)
{
    addrinfo hints{};
    hints.ai_family = family;
    hints.ai_flags = flags;
    addrinfo* results = nullptr;
    if (getaddrinfo(name.c_str(), nullptr, &hints, &results) != 0)
        return {};

    std::set<std::string> addresses;
    for (auto entry = results; entry; entry = entry->ai_next)
    {
        if (entry->ai_family != AF_INET)
            continue;

        char text[INET_ADDRSTRLEN]{};
        const auto& address = reinterpret_cast<const sockaddr_in*>(entry->ai_addr)->sin_addr;
        addresses.insert(inet_ntop(AF_INET, &address, text, sizeof text));
    }
    freeaddrinfo(results);
    return addresses;
}
} // namespace

TEST(DnsSdProvider_IntegrationTests, resolvesHostsThroughTheHostResolver)
{
    mp::backend::DnsSdProvider dns;
    dns.set_host("probe", {mp::IPAddress{"10.99.0.42"}});
    dns.start("Multipass-IT-Resolve.local");

    EXPECT_THAT(resolve("probe.multipass-it-resolve.local"), ElementsAre("10.99.0.42"));
    EXPECT_THAT(resolve("PROBE.Multipass-IT-Resolve.local"), ElementsAre("10.99.0.42"));
}

TEST(DnsSdProvider_IntegrationTests, replacesTheAddressesOfAHost)
{
    mp::backend::DnsSdProvider dns;
    dns.start("multipass-it-replace.local");
    dns.set_host("probe", {mp::IPAddress{"10.99.0.1"}});
    ASSERT_THAT(resolve("probe.multipass-it-replace.local"), ElementsAre("10.99.0.1"));

    dns.set_host("probe", {mp::IPAddress{"10.99.0.2"}});

    EXPECT_THAT(resolve("probe.multipass-it-replace.local"), ElementsAre("10.99.0.2"));
}

TEST(DnsSdProvider_IntegrationTests, stopsResolvingRemovedHosts)
{
    mp::backend::DnsSdProvider dns;
    dns.start("multipass-it-remove.local");
    dns.set_host("probe", {mp::IPAddress{"10.99.0.42"}});
    dns.set_host("other", {mp::IPAddress{"10.99.0.43"}});
    ASSERT_THAT(resolve("probe.multipass-it-remove.local"), Not(IsEmpty()));

    dns.remove_host("PROBE");

    EXPECT_THAT(resolve("probe.multipass-it-remove.local"), IsEmpty());
    EXPECT_THAT(resolve("other.multipass-it-remove.local"), ElementsAre("10.99.0.43"));
}

TEST(DnsSdProvider_IntegrationTests, unpublishesOnDestruction)
{
    {
        mp::backend::DnsSdProvider dns;
        dns.set_host("probe", {mp::IPAddress{"10.99.0.42"}});
        dns.start("multipass-it-destroy.local");
        ASSERT_THAT(resolve("probe.multipass-it-destroy.local"), Not(IsEmpty()));
    }

    EXPECT_THAT(resolve("probe.multipass-it-destroy.local"), IsEmpty());
}
