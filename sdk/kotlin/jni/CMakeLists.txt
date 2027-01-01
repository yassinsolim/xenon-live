# The native half of NativeBridge.kt. In the CMakeLists.txt of the app's native code:
#   add_subdirectory(xenon-live/sdk/kotlin/jni xenon_live_jni)
#   target_link_libraries(my_game PRIVATE xenon_live_jni)
#
# On a PC it makes the library of JniTest.kt as well.
cmake_minimum_required(VERSION 3.16)
project(xenon_live_jni LANGUAGES C)

find_package(Threads REQUIRED)
# An object library: the linker would leave the functions that only Java calls out of a static one.
add_library(xenon_live_jni OBJECT xenon_live_jni.c)
target_include_directories(xenon_live_jni PUBLIC ${CMAKE_CURRENT_SOURCE_DIR})
target_compile_features(xenon_live_jni PUBLIC c_std_11)
target_compile_options(xenon_live_jni PRIVATE -Wall -Wextra -Wconversion -Werror)
set_target_properties(xenon_live_jni PROPERTIES POSITION_INDEPENDENT_CODE ON C_EXTENSIONS OFF)
target_link_libraries(xenon_live_jni PUBLIC Threads::Threads)

if(NOT ANDROID)
  set(JAVA_AWT_LIBRARY NotNeeded)
  set(JAVA_AWT_INCLUDE_PATH NotNeeded)
  find_package(JNI REQUIRED)
  target_include_directories(xenon_live_jni SYSTEM PUBLIC ${JAVA_INCLUDE_PATH} ${JAVA_INCLUDE_PATH2})
  add_library(test_jni SHARED test_jni.c)
  target_link_libraries(test_jni PRIVATE xenon_live_jni)
endif()
