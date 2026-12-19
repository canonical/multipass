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

#include <bit>
#include <random>

namespace multipass
{
namespace
{
constexpr auto log_category = "dhcp-release";
constexpr std::uint16_t dhcp_server_port = 67;

template <std::size_t N>
using Bytes = std::array<std::uint8_t, N>;

struct ReleaseWire
{
    Bytes<4> header{1, 1, 6, 0}; // BOOTREQUEST, Ethernet, MAC length, hops
    Bytes<4> xid{};
    Bytes<2> secs{}, flags{};
    Bytes<4> ciaddr{}, yiaddr{}, siaddr{}, giaddr{};
    Bytes<6> chaddr{};
    Bytes<10> chaddr_padding{};
    Bytes<64> sname{};
    Bytes<128> file{};
    Bytes<4> magic_cookie{0x63, 0x82, 0x53, 0x63};
    Bytes<3> message_type{53, 1, 7}; // DHCPRELEASE
    Bytes<2> server_id_header{54, 4};
    Bytes<4> server_id{};
    std::uint8_t end{255};
};
static_assert(sizeof(ReleaseWire) == sizeof(DhcpRelease::Packet));
} // namespace

std::optional<DhcpRelease::Packet> DhcpRelease::build_release_packet(const std::string& mac_address,
                                                                     const IPAddress& client_ip,
                                                                     const IPAddress& server_ip)
{
    const auto mac = utils::parse_mac_address(mac_address);
    if (!mac)
    {
        logging::warn(log_category, "Cannot build DHCPRELEASE for invalid MAC `{}`", mac_address);
        return std::nullopt;
    }

    ReleaseWire wire;
    const std::uint32_t xid = std::random_device{}(); // Opaque token; no reply is expected.
    wire.xid = std::bit_cast<decltype(wire.xid)>(xid);
    wire.ciaddr = client_ip.octets;
    wire.chaddr = *mac;
    wire.server_id = server_ip.octets;
    return std::bit_cast<Packet>(wire);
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

    if (!ec)
        socket.send_to(boost::asio::buffer(*packet), {server_address, dhcp_server_port}, 0, ec);

    if (ec)
    {
        logging::warn(log_category,
                      "Could not send DHCPRELEASE to {} for {} ({}): {}",
                      server_ip.as_string(),
                      client_ip.as_string(),
                      mac_address,
                      ec.message());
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
