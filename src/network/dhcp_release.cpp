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

#include "dhcp_release_socket.h"

#include <multipass/dhcp_release.h>
#include <multipass/logging/log.h>
#include <multipass/utils.h>

#include <boost/asio/buffer.hpp>
#include <boost/asio/io_context.hpp>
#include <boost/asio/ip/udp.hpp>
#include <boost/system/error_code.hpp>

#include <algorithm>
#include <cstring>
#include <random>

namespace multipass
{
namespace
{
constexpr auto log_category = "dhcp-release";
constexpr std::uint8_t bootp_request = 1;
constexpr std::uint8_t ethernet_htype = 1;
constexpr std::size_t bootp_header_size = 236;
constexpr std::size_t bootp_xid_offset = 4;
constexpr std::size_t bootp_ciaddr_offset = 12;
constexpr std::size_t bootp_chaddr_offset = 28;
constexpr std::uint8_t dhcp_option_end = 255;
constexpr std::uint16_t dhcp_server_port = 67;
} // namespace

std::optional<std::vector<std::uint8_t>> DhcpRelease::build_release_packet(
    const std::string& mac_address,
    const IPAddress& client_ip,
    const IPAddress& server_ip)
{
    const auto mac = utils::parse_mac_address(mac_address);
    if (!mac)
    {
        logging::warn(log_category, "Cannot build DHCPRELEASE for invalid MAC `{}`", mac_address);
        return std::nullopt;
    }

    // RFC 2131 DHCPRELEASE: 236-byte BOOTP header + 4-byte magic cookie + options (53, 54, 255).
    std::vector<std::uint8_t> packet(bootp_header_size, 0);
    packet[0] = bootp_request;
    packet[1] = ethernet_htype;
    packet[2] = static_cast<std::uint8_t>(mac->size());

    const std::uint32_t xid = std::random_device{}(); // Opaque token; no reply is expected.
    std::memcpy(packet.data() + bootp_xid_offset, &xid, sizeof(xid));

    std::ranges::copy(client_ip.octets, packet.begin() + bootp_ciaddr_offset);
    std::ranges::copy(*mac, packet.begin() + bootp_chaddr_offset);

    packet.insert(packet.end(),
                  {0x63,
                   0x82,
                   0x53,
                   0x63, // DHCP magic cookie
                   53,
                   1,
                   7, // Message type: RELEASE
                   54,
                   4}); // Server identifier: IPv4
    packet.insert(packet.end(), server_ip.octets.begin(), server_ip.octets.end());
    packet.push_back(dhcp_option_end);

    return packet;
}

bool DhcpRelease::send_release(const std::string& mac_address,
                               const IPAddress& client_ip,
                               const IPAddress& server_ip,
                               const std::string& interface_name) const
{
    const auto packet = build_release_packet(mac_address, client_ip, server_ip);
    if (!packet)
        return false;

    using boost::asio::ip::udp;

    boost::asio::io_context io_context;
    udp::socket socket{io_context};
    boost::system::error_code ec;

    const auto server_address = boost::asio::ip::make_address_v4(server_ip.octets);
    socket.open(udp::v4(), ec);
    if (!ec)
        detail::bind_dhcp_release_socket(socket, server_address, interface_name, ec);

    std::size_t written = 0;
    if (!ec)
        written = socket.send_to(boost::asio::buffer(*packet),
                                 {server_address, dhcp_server_port},
                                 0,
                                 ec);

    if (ec || written != packet->size())
    {
        logging::warn(log_category,
                      "Could not send DHCPRELEASE to {} for {} ({}): {}",
                      server_ip.as_string(),
                      client_ip.as_string(),
                      mac_address,
                      ec ? ec.message() : "short write");
        return false;
    }

    logging::debug(log_category,
                   "Sent DHCPRELEASE to {} for {} ({})",
                   server_ip.as_string(),
                   client_ip.as_string(),
                   mac_address);
    return true;
}
} // namespace multipass
