# Nintendo Switch, with devkitPro's switch-dev, switch-curl and switch-mbedtls:
#   cmake -S sdk/examples/switch -B build -DCMAKE_TOOLCHAIN_FILE=$DEVKITPRO/cmake/Switch.cmake \
#     -DXENON_LIVE_URL=https://example.org/social -DXENON_LIVE_AUDIENCE=example.org
cmake_minimum_required(VERSION 3.16)
project(xenon_live_switch LANGUAGES C CXX)

set(XENON_LIVE_URL "" CACHE STRING "The server")
set(XENON_LIVE_AUDIENCE "" CACHE STRING "Its XENON_LIVE_AUDIENCE")

add_subdirectory(${CMAKE_CURRENT_SOURCE_DIR}/../.. xenon_live)
find_package(PkgConfig REQUIRED)
pkg_check_modules(CURL REQUIRED IMPORTED_TARGET libcurl)

add_executable(xenon_live_switch main.cpp keys_mbedtls.cpp ../common/curl_transport.cpp)
target_compile_features(xenon_live_switch PRIVATE cxx_std_20)
target_include_directories(xenon_live_switch PRIVATE ../common)
target_compile_definitions(xenon_live_switch PRIVATE
  XENON_LIVE_URL="${XENON_LIVE_URL}" XENON_LIVE_AUDIENCE="${XENON_LIVE_AUDIENCE}")
# curl speaks TLS with the console's own service and its certificates; mbedTLS is only for the keys.
target_link_libraries(xenon_live_switch PRIVATE xenon_live PkgConfig::CURL z mbedcrypto)
xenon_live_warnings(xenon_live_switch)

nx_generate_nacp(OUTPUT xenon_live_switch.nacp NAME "xenon-live demo" AUTHOR "xenon-live" VERSION "0.2.0")
nx_create_nro(xenon_live_switch NACP xenon_live_switch.nacp)
