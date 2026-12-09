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
#include <multipass/singleton.h>

#include <array>
#include <cstdint>
#include <optional>
#include <string>

#define MP_DHCP_RELEASE multipass::DhcpRelease::instance()

namespace multipass
{
class DhcpRelease : public Singleton<DhcpRelease>
{
public:
    using Singleton<DhcpRelease>::Singleton;

    using Packet = std::array<std::uint8_t, 250>;

    [[nodiscard]] static std::optional<Packet> build_release_packet(const std::string& mac_address,
                                                                    const IPAddress& client_ip,
                                                                    const IPAddress& server_ip);

    [[nodiscard]] virtual bool send_release(const std::string& mac_address,
                                            const IPAddress& client_ip,
                                            const IPAddress& server_ip,
                                            const std::string& interface_name = {}) const;
};
} // namespace multipass
