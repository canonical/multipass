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

#pragma once

#include <multipass/ip_address.h>

#include <ws2tcpip.h>

#include <iphlpapi.h>

#include <array>
#include <cstdint>
#include <optional>
#include <string>

namespace multipass
{
[[nodiscard]] std::optional<std::array<std::uint8_t, 6>> parse_mac_address(std::string mac_address);

// Only entries on `interface_luid` are considered: the same MAC can have permanent entries on
// other interfaces, e.g. leases offered by DHCP servers of other networks on the same vSwitch.
[[nodiscard]] std::optional<std::string> permanent_ipv4_neighbor(const std::string& mac_address,
                                                                 const NET_LUID& interface_luid);
[[nodiscard]] bool remove_permanent_ipv4_neighbors(const std::string& mac_address,
                                                   const NET_LUID& interface_luid);

// Best-effort release on the VM's ICS interface, followed by local neighbor cleanup.
[[nodiscard]] bool release_ics_lease(const std::string& mac_address,
                                     const std::optional<IPAddress>& client_ip,
                                     const NET_LUID& interface_luid);
} // namespace multipass
