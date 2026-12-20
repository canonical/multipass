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
#

set (CMAKE_AUTOMOC ON)

include(c_mock_defines.cmake)

find_package(GTest CONFIG REQUIRED)
find_package(premock CONFIG REQUIRED)

##############################################################################
# FIXME: Move unit and integration tests to their separate sub folders
add_executable(multipass_integration_tests
  common.cpp
  temp_dir.cpp
  test_libssh.cpp
)
target_link_libraries(multipass_integration_tests
  PRIVATE
  GTest::gmock_main
  Qt6::Core fmt::fmt-header-only
  libssh_wrapper
  platform
)
target_include_directories(multipass_integration_tests
  PRIVATE ${CMAKE_SOURCE_DIR}
  PRIVATE ${CMAKE_SOURCE_DIR}/src
  PRIVATE ${CMAKE_SOURCE_DIR}/src/platform/backends
)
if(MULTIPASS_ENABLE_INSIGHTS)
  target_sources(multipass_integration_tests PRIVATE test_libinsights.cpp)
  target_link_libraries(multipass_integration_tests PRIVATE ubuntu-insights::insights)
endif()
add_test(NAME multipass_integration_tests COMMAND multipass_integration_tests)
##############################################################################

add_executable(multipass_cpp_tests
  common.cpp
  daemon_test_fixture.cpp
  file_operations.cpp
  image_host_remote_count.cpp
  json_test_utils.cpp
  main.cpp
  mischievous_url_downloader.cpp
  mock_logger.cpp
  mock_openssl_syscalls.cpp
  mock_process_factory.cpp
  mock_sftp.cpp
  mock_ssh.cpp
  mock_ssh_client.cpp
  mock_standard_paths.cpp
  path.cpp
  reset_process_factory.cpp
  stub_process_factory.cpp
  temp_dir.cpp
  temp_file.cpp
  test_alias_dict.cpp
  test_argparser.cpp
  test_base_availability_zone.cpp
  test_base_availability_zone_manager.cpp
  test_base_snapshot.cpp
  test_base_virtual_machine.cpp
  test_base_virtual_machine_factory.cpp
  test_basic_process.cpp
  test_cli_client.cpp
  test_cli_prompters.cpp
  test_client_cert_store.cpp
  test_client_common.cpp
  test_client_logger.cpp
  test_cloud_init_iso.cpp
  test_common_callbacks.cpp
  test_constants.cpp
  test_custom_image_host.cpp
  test_daemon.cpp
  test_daemon_authenticate.cpp
  test_daemon_clone.cpp
  test_daemon_delete.cpp
  test_daemon_images.cpp
  test_daemon_migration_guard.cpp # TODO hyperv migration, remove
  test_daemon_mount.cpp
  test_daemon_remotes.cpp
  test_daemon_restart.cpp
  test_daemon_snapshot_restore.cpp
  test_daemon_snapshots.cpp
  test_daemon_start.cpp
  test_daemon_stop.cpp
  test_daemon_suspend.cpp
  test_daemon_umount.cpp
  test_daemon_wait_ready.cpp
  test_daemon_zones.cpp
  test_delayed_shutdown.cpp
  test_disabled_copy_move.cpp
  test_dns_server.cpp
  test_exception.cpp
  test_file_ops.cpp
  test_format_utils.cpp
  test_global_settings_handlers.cpp
  test_guest_mount_record.cpp
  test_id_mappings.cpp
  test_image_vault.cpp
  test_image_vault_utils.cpp
  test_instance_settings_handler.cpp
  test_ip_address.cpp
  test_json_utils.cpp
  test_log.cpp
  test_log_location.cpp
  test_memory_size.cpp
  test_mock_standard_paths.cpp
  test_mount_handler.cpp
  test_new_release_monitor.cpp
  test_output_formatter.cpp
  test_permission_utils.cpp
  test_persistent_settings_handler.cpp
  test_plain_sftp_session.cpp
  test_plain_ssh_session.cpp
  test_plain_ssh_session_mocked_libssh.cpp
  test_private_pass_provider.cpp
  test_qemu_img_utils.cpp
  test_qemuimg_process_spec.cpp
  test_qt_shared_future.cpp
  test_recursive_dir_iter.cpp
  test_remote_settings_handler.cpp
  test_rust_integration.cpp
  test_semver_compare.cpp
  test_setting_specs.cpp
  test_settings.cpp
  test_sftp_client.cpp
  test_sftp_dir_iterator.cpp
  test_sftp_utils.cpp
  test_sftpserver.cpp
  test_simple_streams_index.cpp
  test_simple_streams_manifest.cpp
  test_singleton.cpp
  test_ssh_client.cpp
  test_ssh_exec_failure.cpp
  test_ssh_key_provider.cpp
  test_ssh_process.cpp
  test_sshfs_mount_handler.cpp
  test_sshfs_server_process_spec.cpp
  test_sshfsmount.cpp
  test_ssl_cert_provider.cpp
  test_standard_logger.cpp
  test_subnet.cpp
  test_timer.cpp
  test_top_catch_all.cpp
  test_ubuntu_image_host.cpp
  test_url_downloader.cpp
  test_utils.cpp
  test_virtual_machine_mounts.cpp
  test_vm_image_info.cpp
  test_vm_mount.cpp
  test_with_mocked_bin_path.cpp
  test_xz_image_decoder.cpp
  test_yaml_node_utils.cpp
)

# TODO hyperv migration, remove
if(HCS_ENABLED)
  target_sources(multipass_cpp_tests PRIVATE test_hyperv_migration_records.cpp)
endif()

target_include_directories(multipass_cpp_tests
  PRIVATE ${CMAKE_SOURCE_DIR}
  PRIVATE ${CMAKE_SOURCE_DIR}/src
  PRIVATE ${CMAKE_SOURCE_DIR}/src/platform/backends
)

target_compile_definitions(multipass_cpp_tests PRIVATE WITH_SERVER)
target_compile_definitions(libssh_wrapper_test PRIVATE ${c_mock_defines})

target_compile_definitions(utils_test PRIVATE
  -DEVP_PBE_scrypt=ut_premock_EVP_PBE_scrypt)

target_link_libraries(multipass_cpp_tests
  cert
  client
  daemon
  delayed_shutdown
  dns
  GTest::gtest_main
  GTest::gmock_main
  ip_address
  iso
  network
  namegen
  rslogger
  settings
  simplestreams
  sftp_test
  ssh_test
  ssh_client_test
  sshfs_mount_test
  utils_test
  xz_image_decoder
  # 3rd-party
  premock::premock
  scope_guard
  yaml-cpp::yaml-cpp
)

add_test(NAME multipass_cpp_tests
  COMMAND multipass_cpp_tests
)

foreach(BACKEND IN LISTS MULTIPASS_BACKENDS)
  string(TOUPPER ${BACKEND}_ENABLED DEF)
  target_compile_definitions(multipass_cpp_tests PRIVATE ${DEF})
endforeach()

string(TOLOWER ${CMAKE_HOST_SYSTEM_PROCESSOR} MANIFEST_ARCH)
if (${MANIFEST_ARCH} STREQUAL "x86_64")
  string(TOLOWER "amd64" MANIFEST_ARCH)
elseif (${MANIFEST_ARCH} STREQUAL "ppc64le")
  string(TOLOWER "ppc64el" MANIFEST_ARCH)
endif()

target_compile_definitions(multipass_cpp_tests PRIVATE -DMANIFEST_ARCH="${MANIFEST_ARCH}")

file(GLOB_RECURSE TEST_DATA_FILES
     CONFIGURE_DEPENDS
     RELATIVE "${CMAKE_CURRENT_SOURCE_DIR}"
     "test_data/*")

set(TEMPLATE_FILES "")
set(PLAIN_TEST_DATA_FILES "")
foreach(f IN LISTS TEST_DATA_FILES)
    if (f MATCHES "\\.in$")
        list(APPEND TEMPLATE_FILES "${f}")
    else()
        list(APPEND PLAIN_TEST_DATA_FILES "${f}")
    endif()
endforeach()

foreach(f IN LISTS TEMPLATE_FILES)
    string(REGEX REPLACE "\\.in$" "" out_rel "${f}")
    configure_file(
        "${CMAKE_CURRENT_SOURCE_DIR}/${f}"
        "${CMAKE_RUNTIME_OUTPUT_DIRECTORY}/${out_rel}"
        @ONLY
    )
endforeach()

set(COPIED_PLAIN_FILES "")
foreach(f IN LISTS PLAIN_TEST_DATA_FILES)
    set(src "${CMAKE_CURRENT_SOURCE_DIR}/${f}")
    set(dst "${CMAKE_RUNTIME_OUTPUT_DIRECTORY}/${f}")
    get_filename_component(dst_dir "${dst}" DIRECTORY)
    file(MAKE_DIRECTORY "${dst_dir}")

    add_custom_command(
        OUTPUT "${dst}"
        COMMAND ${CMAKE_COMMAND} -E copy_if_different "${src}" "${dst}"
        DEPENDS "${src}"
    )
    list(APPEND COPIED_PLAIN_FILES "${dst}")
endforeach()

add_custom_target(copy_test_data ALL DEPENDS ${COPIED_PLAIN_FILES})
add_dependencies(multipass_cpp_tests copy_test_data)

set(TEST_DATA_DIR "${CMAKE_RUNTIME_OUTPUT_DIRECTORY}/test_data")
configure_file(
  test_data_path.h.in
  ${MULTIPASS_GENERATED_SOURCE_DIR}/multipass/test_data_path.h
  @ONLY)
target_include_directories(multipass_cpp_tests PRIVATE ${MULTIPASS_GENERATED_SOURCE_DIR}/multipass/gen)

# Mock binaries for testing BasicProcess (cross-platform compatible)
add_executable(mock_process
  mock_process.cpp)

set_target_properties(mock_process
  PROPERTIES
  RUNTIME_OUTPUT_DIRECTORY "${CMAKE_BINARY_DIR}/bin/mocks"
  RUNTIME_OUTPUT_DIRECTORY_DEBUG "${CMAKE_BINARY_DIR}/bin/mocks"
  RUNTIME_OUTPUT_DIRECTORY_RELEASE "${CMAKE_BINARY_DIR}/bin/mocks")

add_dependencies(multipass_cpp_tests mock_process)

add_executable(mock-qemu-img
  qemu/mock_qemuimg.cpp)

set_target_properties(mock-qemu-img
  PROPERTIES
  RUNTIME_OUTPUT_DIRECTORY "${CMAKE_BINARY_DIR}/bin/mocks"
  RUNTIME_OUTPUT_DIRECTORY_DEBUG "${CMAKE_BINARY_DIR}/bin/mocks"
  RUNTIME_OUTPUT_DIRECTORY_RELEASE "${CMAKE_BINARY_DIR}/bin/mocks")

add_dependencies(multipass_cpp_tests mock-qemu-img)

if(MSVC)
  add_definitions(-DGTEST_LANG_CXX11=1)
  target_compile_options(multipass_cpp_tests PRIVATE /bigobj)
elseif(APPLE)
  set(CMAKE_CXX_FLAGS "-Wno-inconsistent-missing-override")
  add_definitions(-DHOST_ARCH="${HOST_ARCH}")
endif()

target_include_directories(multipass_cpp_tests
  BEFORE
    PRIVATE ${CMAKE_SOURCE_DIR}/src/platform/backends/shared/${MULTIPASS_PLATFORM}
)

add_subdirectory(${MULTIPASS_PLATFORM})

foreach(BACKEND IN LISTS MULTIPASS_BACKENDS)
  add_subdirectory(${BACKEND})
endforeach()

# TODO hyperv migration, remove
if(HCS_ENABLED)
  add_subdirectory(hyperv_migration)
endif()

if (UNIX)
  add_subdirectory(unix)
endif()
