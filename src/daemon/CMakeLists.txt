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

add_library(daemon STATIC
  cli.cpp
  daemon.cpp
  daemon_config.cpp
  daemon_init_settings.cpp
  daemon_rpc.cpp
  default_vm_image_vault.cpp
  instance_settings_handler.cpp
  db_migration.cpp
  mount_motd_cloud_init.cpp
  runtime_instance_info_helper.cpp
  snapshot_settings_handler.cpp
  ${CMAKE_SOURCE_DIR}/include/multipass/qt_shared_future.h
)

# TODO hyperv migration, remove
if(HCS_ENABLED)
  target_compile_definitions(daemon PRIVATE HCS_ENABLED)
  target_sources(daemon PRIVATE
    hyperv_driver_transition.cpp
    hyperv_migration.cpp)
  target_link_libraries(daemon hyperv_migration hcs_backend)
endif()

include_directories(daemon
  ${CMAKE_SOURCE_DIR}/src/platform/backends)

# Bake the mount MOTD script in, as a raw string literal
set(MOUNT_MOTD_SCRIPT_FILE ${CMAKE_SOURCE_DIR}/data/guest/mount_motd.sh)
set_property(DIRECTORY APPEND PROPERTY CMAKE_CONFIGURE_DEPENDS ${MOUNT_MOTD_SCRIPT_FILE})
file(READ ${MOUNT_MOTD_SCRIPT_FILE} MOUNT_MOTD_SCRIPT)
if(NOT MULTIPASS_GUEST_MOUNT_RECORDS_DIR)
  message(FATAL_ERROR "MULTIPASS_GUEST_MOUNT_RECORDS_DIR is not set")
endif()
string(CONFIGURE "${MOUNT_MOTD_SCRIPT}" MOUNT_MOTD_SCRIPT @ONLY)
if(MOUNT_MOTD_SCRIPT MATCHES "\\)sh\"")
  message(FATAL_ERROR "${MOUNT_MOTD_SCRIPT_FILE} contains the raw string delimiter `)sh\"`")
endif()
file(CONFIGURE
  OUTPUT ${CMAKE_CURRENT_BINARY_DIR}/mount_motd.sh.inc
  CONTENT "R\"sh(@MOUNT_MOTD_SCRIPT@)sh\"\n"
  @ONLY)
target_include_directories(daemon PRIVATE ${CMAKE_CURRENT_BINARY_DIR})

target_link_libraries(daemon
  cert
  delayed_shutdown
  fmt::fmt-header-only
  image_host
  logger
  namegen
  platform
  rpc
  settings
  ssh
  sshfs_mount
  telemetry
  ui_wording
  utils
  Qt6::Core
  Qt6::Network
  xz_image_decoder
  yaml-cpp::yaml-cpp)

add_library(delayed_shutdown STATIC
  delayed_shutdown_timer.cpp
  ${CMAKE_SOURCE_DIR}/include/multipass/delayed_shutdown_timer.h)

target_link_libraries(delayed_shutdown
  fmt::fmt-header-only
  logger
  ssh_common
  Qt6::Core
)

if(MSVC)
  prepare_windows_version_resource(
    MULTIPASSD_RC_SOURCE
    multipassd
    "Multipass Daemon"
    "multipassd"
    "multipassd.exe"
  )
  add_executable(multipassd daemon_main_win.cpp ${MULTIPASSD_RC_SOURCE})
  qt6_disable_unicode_defines(multipassd)
else()
  add_executable(multipassd daemon_main.cpp)
endif()

target_link_libraries(multipassd
  fmt::fmt-header-only
  daemon)

# this TLS plugin is common to all platforms, so we can retrieve it
find_package(Qt6QTlsBackendCertOnlyPlugin PATHS ${Qt6Network_DIR})
# the IMPORTED_LOCATION is defined for RELEASE on all platforms, so we use that to get the path of the shared lib itself
get_target_property(QT_TLS_PLUGIN_PATH Qt6::QTlsBackendCertOnlyPlugin IMPORTED_LOCATION_RELEASE)
# the path of the root plugins dir is two dirs up from the path of the shared lib we just retrieved
cmake_path(GET QT_TLS_PLUGIN_PATH PARENT_PATH QT_TLS_PLUGIN_DIR)
cmake_path(GET QT_TLS_PLUGIN_DIR PARENT_PATH QT_PLUGINS_DIR)
# this way of retrieving the Qt plugins directory is kind of a hack
# this information was extracted from Qt's cmake files, but it has no stability guarantee

if (NOT IS_DIRECTORY ${QT_PLUGINS_DIR}/tls)
    message(FATAL_ERROR "Failed to retrieve Qt 'tls' plugin directory")
endif()

if(APPLE)
  set_target_properties( multipassd PROPERTIES INSTALL_RPATH "@executable_path/../lib" )

  # Copy any framework depenencies into the install directory for packaging
  install(CODE "
    include(${CMAKE_SOURCE_DIR}/packaging/FrameworkUtilities.cmake)
    install_frameworks(\"${CMAKE_RUNTIME_OUTPUT_DIRECTORY}/multipassd\" \"\$ENV{DESTDIR}\${CMAKE_INSTALL_PREFIX}/lib\")
    " COMPONENT multipassd)

  file(GLOB QT_TLS_PLUGIN_FILES "${QT_PLUGINS_DIR}/tls/*.dylib")
  install(FILES ${QT_TLS_PLUGIN_FILES} DESTINATION plugins/tls COMPONENT multipassd)

endif(APPLE)

install(TARGETS multipassd
  DESTINATION bin
  COMPONENT multipassd)

if(MSVC)
  install(CODE "
    include(BundleUtilities)
    fixup_bundle(\"\${CMAKE_INSTALL_PREFIX}/bin/multipassd.exe\"  \"\"  \"${CMAKE_RUNTIME_OUTPUT_DIRECTORY}\")
    " COMPONENT multipassd)

  file(GLOB SSL_DLLS "${OPENSSL_INCLUDE_DIR}/../*.dll")
  install(FILES ${SSL_DLLS} DESTINATION bin COMPONENT multipassd)

  file(GLOB QT_TLS_PLUGIN_FILES "${QT_PLUGINS_DIR}/tls/*.dll")
  install(FILES ${QT_TLS_PLUGIN_FILES} DESTINATION bin/tls COMPONENT multipassd)

endif()
