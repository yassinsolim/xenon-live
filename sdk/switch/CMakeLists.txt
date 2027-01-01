# The client for Nintendo Switch ports, with devkitPro's switch-dev, switch-curl and switch-mbedtls. In the port:
#   add_subdirectory(xenon-live/sdk/switch xenon_live)
#   target_link_libraries(my_game PRIVATE xenon_live::nx)
#
# On Linux it builds as well, with tests/host/switch.h in place of libnx, for the tests:
#   cmake -S sdk/switch -B build && cmake --build build && ctest --test-dir build
cmake_minimum_required(VERSION 3.16)
project(xenon_live_nx LANGUAGES C CXX)

if(NOT TARGET xenon_live)
  add_subdirectory(${CMAKE_CURRENT_SOURCE_DIR}/.. xenon_live_sdk)
endif()

add_library(xenon_live_nx STATIC src/xenon_live_nx.cpp src/keys_mbedtls.cpp ../examples/common/curl_transport.cpp)
add_library(xenon_live::nx ALIAS xenon_live_nx)
target_include_directories(xenon_live_nx PUBLIC include ../examples/common)
target_compile_features(xenon_live_nx PUBLIC cxx_std_20)
xenon_live_warnings(xenon_live_nx)

# curl speaks TLS with the console's own service and its certificates; mbedTLS is only for the keys.
if(CMAKE_SYSTEM_NAME STREQUAL "NintendoSwitch")
  find_package(PkgConfig REQUIRED)
  pkg_check_modules(XENON_LIVE_CURL REQUIRED IMPORTED_TARGET libcurl)
  target_link_libraries(xenon_live_nx PUBLIC xenon_live PkgConfig::XENON_LIVE_CURL z mbedcrypto)
else()
  find_package(CURL 7.68 REQUIRED)
  find_package(Threads REQUIRED)
  find_path(MBEDTLS_INCLUDE_DIR mbedtls/pk.h REQUIRED)
  find_library(MBEDCRYPTO_LIBRARY mbedcrypto REQUIRED)
  target_include_directories(xenon_live_nx SYSTEM PUBLIC tests/host ${MBEDTLS_INCLUDE_DIR})
  target_link_libraries(xenon_live_nx PUBLIC xenon_live CURL::libcurl ${MBEDCRYPTO_LIBRARY} Threads::Threads)

  enable_testing()
  add_executable(test_nx tests/test_nx.cpp)
  target_link_libraries(test_nx PRIVATE xenon_live_nx)
  xenon_live_warnings(test_nx)
  add_test(NAME test_nx COMMAND test_nx)

  # Needs a server: test_live_nx <url> <audience>
  add_executable(test_live_nx ../tests/test_live.cpp)
  target_link_libraries(test_live_nx PRIVATE xenon_live_nx)
  xenon_live_warnings(test_live_nx)
endif()
