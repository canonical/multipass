target_sources(multipass_cpp_tests
  PRIVATE
  ${CMAKE_CURRENT_LIST_DIR}/test_platform_osx.cpp
  ${CMAKE_CURRENT_LIST_DIR}/test_backend_utils.cpp
)

target_sources(multipass_integration_tests
  PRIVATE
  ${CMAKE_CURRENT_LIST_DIR}/test_it_dns_provider.cpp
)

target_link_libraries(multipass_integration_tests PRIVATE shared_macos)
