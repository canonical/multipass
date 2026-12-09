/*
 * Copyright (C) Canonical, Ltd.
 *
 * This program is free software; you can redistribute it and/or modify
 * it under the terms of the GNU General Public License version 3 as
 * published by the Free Software Foundation.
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

#include "network_utils.h"

#include "dhcp_release.h"
#include "net_io_api.h"

#include <multipass/logging/log.h>
#include <multipass/utils.h>

#include <fmt/format.h>

#include <windows.h>
#include <WS2tcpip.h>
#include <WinSock2.h>
#include <iphlpapi.h>
#include <netioapi.h>
#include <winternl.h>

#include <algorithm>
#include <array>
#include <charconv>
#include <cstring>
#include <vector>

namespace multipass
{
namespace
{
constexpr auto log_category = "windows-network";
constexpr std::size_t ethernet_address_length = 6;

std::string ipv4_to_string(const IN_ADDR& address)
{
    return fmt::format("{}.{}.{}.{}",
                       address.S_un.S_un_b.s_b1,
                       address.S_un.S_un_b.s_b2,
                       address.S_un.S_un_b.s_b3,
                       address.S_un.S_un_b.s_b4);
}

bool matches_mac(const MIB_IPNET_ROW2& row,
                 const std::array<std::uint8_t, ethernet_address_length>& mac,
                 const NET_LUID& interface_luid)
{
    return row.Address.si_family == AF_INET && row.State == NlnsPermanent &&
           row.InterfaceLuid.Value == interface_luid.Value &&
           row.PhysicalAddressLength == ethernet_address_length &&
           std::memcmp(row.PhysicalAddress, mac.data(), mac.size()) == 0;
}

std::optional<std::array<std::uint8_t, ethernet_address_length>> validated_mac(
    const std::string& mac_address)
{
    const auto mac = parse_mac_address(mac_address);
    if (!mac)
        logging::error(log_category, "Invalid MAC address `{}`", mac_address);

    return mac;
}

std::optional<IPAddress> unicast_ipv4_address(const NET_LUID& interface_luid)
{
    auto result = MP_NETIOAPI.GetUnicastIpAddressTable(AF_INET);
    if (result.error != NO_ERROR)
    {
        logging::error(log_category,
                       "GetUnicastIpAddressTable failed with error code {}",
                       result.error);
        return std::nullopt;
    }

    std::optional<IPAddress> address;
    for (ULONG i = 0; i < result.table->NumEntries; ++i)
    {
        const auto& row = result.table->Table[i];
        if (row.Address.si_family != AF_INET || row.InterfaceLuid.Value != interface_luid.Value)
            continue;
        if (address) // An interface alias is not necessarily the ICS server.
            return std::nullopt;
        address.emplace(ntohl(row.Address.Ipv4.sin_addr.s_addr));
    }
    return address;
}
} // namespace

std::optional<std::string> permanent_ipv4_neighbor(const std::string& mac_address,
                                                   const NET_LUID& interface_luid)
{
    const auto mac = validated_mac(mac_address);
    if (!mac)
        return std::nullopt;

    auto result = MP_NETIOAPI.GetIpNetTable2(AF_INET);
    if (result.error != NO_ERROR)
    {
        logging::error(log_category, "GetIpNetTable2 failed with error code {}", result.error);
        return std::nullopt;
    }

    const auto matches = [&mac, &interface_luid](const MIB_IPNET_ROW2& row) {
        return matches_mac(row, *mac, interface_luid);
    };
    const auto* begin = result.table->Table;
    const auto* end = begin + result.table->NumEntries;
    const auto row = std::find_if(begin, end, matches);
    if (row == end)
        return std::nullopt;

    // This is looked up on every IP query (e.g. `list`), so stay quiet about duplicates.
    if (std::find_if(row + 1, end, matches) != end)
        logging::debug(log_category,
                       "Multiple permanent IPv4 neighbors for `{}`, using {}",
                       mac_address,
                       ipv4_to_string(row->Address.Ipv4.sin_addr));

    return ipv4_to_string(row->Address.Ipv4.sin_addr);
}

bool remove_permanent_ipv4_neighbors(const std::string& mac_address, const NET_LUID& interface_luid)
{
    const auto mac = validated_mac(mac_address);
    if (!mac)
        return false;

    auto result = MP_NETIOAPI.GetIpNetTable2(AF_INET);
    if (result.error != NO_ERROR)
    {
        logging::error(log_category, "GetIpNetTable2 failed with error code {}", result.error);
        return false;
    }

    auto success = true;
    const auto* begin = result.table->Table;
    const auto* end = begin + result.table->NumEntries;
    for (auto row = begin; row != end; ++row)
    {
        if (!matches_mac(*row, *mac, interface_luid))
            continue;

        const auto error = MP_NETIOAPI.DeleteIpNetEntry2(row);
        if (error != NO_ERROR && error != ERROR_NOT_FOUND)
        {
            logging::error(log_category,
                           "DeleteIpNetEntry2 failed for {} with error code {}",
                           ipv4_to_string(row->Address.Ipv4.sin_addr),
                           error);
            success = false;
        }
    }

    return success;
}

bool release_ics_lease(const std::string& mac_address,
                       const std::optional<IPAddress>& client_ip,
                       const NET_LUID& interface_luid)
{
    const auto mac = validated_mac(mac_address);
    if (!mac)
        return false;

    auto result = MP_NETIOAPI.GetIpNetTable2(AF_INET);
    if (result.error != NO_ERROR)
    {
        logging::error(log_category, "GetIpNetTable2 failed with error code {}", result.error);
        return false;
    }

    std::vector<IPAddress> lease_ips;
    std::vector<const MIB_IPNET_ROW2*> matching_rows;
    if (client_ip)
        lease_ips.push_back(*client_ip);

    const auto* begin = result.table->Table;
    const auto* end = begin + result.table->NumEntries;
    for (const auto* row = begin; row != end; ++row)
    {
        if (!matches_mac(*row, *mac, interface_luid))
            continue;

        matching_rows.push_back(row);
        const IPAddress ip{ntohl(row->Address.Ipv4.sin_addr.s_addr)};
        if (std::ranges::find(lease_ips, ip) == lease_ips.end())
            lease_ips.push_back(ip);
    }

    bool released = true;
    if (!lease_ips.empty())
    {
        if (const auto gateway_ip = unicast_ipv4_address(interface_luid))
        {
            for (const auto& ip : lease_ips)
                released &= MP_DHCP_RELEASE.send_release(mac_address, ip, *gateway_ip);
        }
        else
        {
            logging::warn(log_category,
                          "Could not resolve ICS gateway IPv4 for interface LUID {} to release "
                          "lease(s) for {}",
                          interface_luid.Value,
                          mac_address);
            released = false;
        }
    }

    bool neighbors_removed = true;
    for (const auto* row : matching_rows)
    {
        const auto error = MP_NETIOAPI.DeleteIpNetEntry2(row);
        if (error != NO_ERROR && error != ERROR_NOT_FOUND)
        {
            logging::error(log_category,
                           "DeleteIpNetEntry2 failed for {} with error code {}",
                           ipv4_to_string(row->Address.Ipv4.sin_addr),
                           error);
            neighbors_removed = false;
        }
    }

    return released && neighbors_removed;
}

std::optional<std::array<std::uint8_t, ethernet_address_length>> parse_mac_address(
    std::string mac_address)
{
    std::ranges::replace(mac_address, '-', ':');

    if (!utils::valid_mac_address(mac_address))
        return std::nullopt;

    std::array<std::uint8_t, ethernet_address_length> address{};
    for (std::size_t index = 0; index < address.size(); ++index)
    {
        unsigned int octet = 0;
        const auto* begin = mac_address.data() + index * 3;
        const auto [end, error] = std::from_chars(begin, begin + 2, octet, 16);
        if (error != std::errc{} || end != begin + 2)
            utils::UNREACHABLE("from_chars");

        address[index] = static_cast<std::uint8_t>(octet);
    }

    return address;
}

} // namespace multipass
