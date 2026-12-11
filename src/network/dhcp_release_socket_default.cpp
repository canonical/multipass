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

namespace multipass::detail
{
void bind_dhcp_release_socket(boost::asio::ip::udp::socket& socket,
                              const boost::asio::ip::address_v4& server_address,
                              const std::string& /*interface_name*/,
                              boost::system::error_code& ec)
{
    socket.bind({server_address, 0}, ec);
}
} // namespace multipass::detail
