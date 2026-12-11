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

#include <net/if.h>
#include <sys/socket.h>

#include <cerrno>

namespace multipass::detail
{
void bind_dhcp_release_socket(boost::asio::ip::udp::socket& socket,
                              const boost::asio::ip::address_v4& server_address,
                              const std::string& interface_name,
                              boost::system::error_code& ec)
{
    if (interface_name.empty())
    {
        socket.bind({server_address, 0}, ec);
        return;
    }

    if (interface_name.size() >= IFNAMSIZ)
    {
        ec = boost::system::errc::make_error_code(boost::system::errc::invalid_argument);
        return;
    }

    // Bind to the bridge interface so dnsmasq sees the packet on the served interface
    // rather than loopback (which dnsmasq ignores via --except-interface=lo).
    if (::setsockopt(socket.native_handle(),
                     SOL_SOCKET,
                     SO_BINDTODEVICE,
                     interface_name.c_str(),
                     static_cast<socklen_t>(interface_name.size() + 1)) == -1)
        ec.assign(errno, boost::system::system_category());
}
} // namespace multipass::detail
