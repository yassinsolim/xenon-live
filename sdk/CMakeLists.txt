cmake_minimum_required(VERSION 3.16)
project(xenon_live VERSION 0.2.0 LANGUAGES C CXX)

if(CMAKE_SOURCE_DIR STREQUAL PROJECT_SOURCE_DIR)
  set(XENON_LIVE_TOP ON)
else()
  set(XENON_LIVE_TOP OFF)
endif()
option(XENON_LIVE_TESTS "Build the tests" ${XENON_LIVE_TOP})
option(XENON_LIVE_DESKTOP_EXAMPLE "Build examples/desktop, which needs libcurl and OpenSSL" OFF)

# C11, no dependencies: src/xenon_live.c may as well be added to a port's own build.
add_library(xenon_live STATIC src/xenon_live.c)
add_library(xenon_live::xenon_live ALIAS xenon_live)
target_include_directories(xenon_live PUBLIC include)
target_compile_features(xenon_live PUBLIC c_std_11)
set_target_properties(xenon_live PROPERTIES POSITION_INDEPENDENT_CODE ON C_EXTENSIONS OFF)

# The bridge from the XAM calls of a XenonRecomp port, a header.
add_library(xenon_live_xam INTERFACE)
add_library(xenon_live::xam ALIAS xenon_live_xam)
target_include_directories(xenon_live_xam INTERFACE xenonrecomp)
target_link_libraries(xenon_live_xam INTERFACE xenon_live)
target_compile_features(xenon_live_xam INTERFACE cxx_std_20)

function(xenon_live_warnings target)
  if(MSVC)
    target_compile_options(${target} PRIVATE /W4 /WX /utf-8)
  else()
    target_compile_options(${target} PRIVATE -Wall -Wextra -Wpedantic -Wconversion -Werror)
  endif()
endfunction()

if(XENON_LIVE_TOP)
  xenon_live_warnings(xenon_live)
endif()

if(XENON_LIVE_TESTS)
  enable_testing()
  add_executable(test_sdk tests/test_sdk.cpp)
  target_link_libraries(test_sdk PRIVATE xenon_live xenon_live_xam)
  set_target_properties(test_sdk PROPERTIES CXX_EXTENSIONS OFF)
  xenon_live_warnings(test_sdk)
  add_test(NAME test_sdk COMMAND test_sdk)
endif()

if(XENON_LIVE_DESKTOP_EXAMPLE)
  add_subdirectory(examples/desktop)
endif()
