# Copyright (C) Canonical, Ltd.
#
# This program is free software: you can redistribute it and/or modify
# it under the terms of the GNU General Public License version 3 as
# published by the Free Software Foundation.
#
# This program is distributed in the hope that it will be useful,
# but WITHOUT ANY WARRANTY; without even the implied warranty of
# MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
# GNU General Public License for more details.
#
# You should have received a copy of the GNU General Public License
# along with this program.  If not, see <http://www.gnu.org/licenses/>.

set(CMAKE_AUTOMOC ON)

if(MULTIPASS_PLATFORM STREQUAL "linux")
  set(DHCP_RELEASE_SOCKET_SRC dhcp_release_socket_linux.cpp)
else()
  set(DHCP_RELEASE_SOCKET_SRC dhcp_release_socket_default.cpp)
endif()

add_library(network STATIC
            dhcp_release.cpp
            ${DHCP_RELEASE_SOCKET_SRC}
            subnet.cpp
            url_downloader.cpp)

add_library(ip_address STATIC
            ip_address.cpp)

add_library(dns STATIC
            dns_message.cpp
            dns_server.cpp
            local_dns_provider.cpp)

target_link_libraries(network
  Boost::asio
  fmt::fmt-header-only
  ip_address
  logger
  utils
  Qt6::Core
  Qt6::Network)

target_link_libraries(ip_address
  fmt::fmt-header-only)

target_link_libraries(dns
  Boost::asio
  c-ares::cares
  fmt::fmt-header-only
  ip_address
  logger)
