# Windows, Linux and macOS. `cmake -S sdk -B build -DXENON_LIVE_DESKTOP_EXAMPLE=ON`
find_package(CURL 7.68 REQUIRED)
find_package(OpenSSL 3.0 REQUIRED COMPONENTS Crypto)
find_package(Threads REQUIRED)

add_library(xenon_live_desktop STATIC ../common/curl_transport.cpp keys_openssl.cpp)
target_include_directories(xenon_live_desktop PUBLIC ${CMAKE_CURRENT_SOURCE_DIR}/../common)
target_compile_features(xenon_live_desktop PUBLIC cxx_std_20)
target_link_libraries(xenon_live_desktop PUBLIC xenon_live PRIVATE CURL::libcurl OpenSSL::Crypto Threads::Threads)
xenon_live_warnings(xenon_live_desktop)

add_executable(xenon_live_demo main.cpp)
target_link_libraries(xenon_live_demo PRIVATE xenon_live_desktop)
xenon_live_warnings(xenon_live_demo)

if(XENON_LIVE_TESTS)
  # Needs a server: test_live <url> <audience>
  add_executable(test_live ${PROJECT_SOURCE_DIR}/tests/test_live.cpp)
  target_link_libraries(test_live PRIVATE xenon_live_desktop)
  xenon_live_warnings(test_live)
endif()
