# From the CMakeLists.txt of the app's native code: add_subdirectory(xenon-live/sdk/examples/android xenon_live)
# and target_link_libraries(<the game's library> PRIVATE xenon_live_android). XenonLivePlatform.kt goes with the
# Kotlin sources of the app; the game's library has to be loaded before one of its native methods is called.
cmake_minimum_required(VERSION 3.16)
project(xenon_live_android LANGUAGES C CXX)

add_subdirectory(${CMAKE_CURRENT_SOURCE_DIR}/../.. xenon_live_sdk)

add_library(xenon_live_android STATIC android_transport.cpp)
target_include_directories(xenon_live_android PUBLIC ${CMAKE_CURRENT_SOURCE_DIR})
target_compile_features(xenon_live_android PUBLIC cxx_std_20)
target_link_libraries(xenon_live_android PUBLIC xenon_live)
xenon_live_warnings(xenon_live_android)
