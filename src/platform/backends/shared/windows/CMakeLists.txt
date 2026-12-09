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

set (CMAKE_AUTOMOC ON)
add_library(shared_win STATIC
  aes.cpp
  dhcp_release.cpp
  file_io_api.cpp
  file_utils.cpp
  powershell.cpp
  process_factory.cpp
  smb_mount_handler.cpp
  wsa_init_wrapper.cpp
  windows_version.cpp
  guid_formatter.cpp
  net_io_api.cpp
  network_utils.cpp
  native_path.cpp
  nrpt_rule.cpp
  wchar_conversion.cpp
  windows_feature_status.cpp)

include_directories(shared_win
  ..)

target_link_libraries(shared_win
  Qt6::Core
  Advapi32
  Boost::asio
  Boost::json
  fmt::fmt-header-only
  ip_address
  Iphlpapi
  logger
  OpenSSL::Crypto
  sftp_client
  utils)
