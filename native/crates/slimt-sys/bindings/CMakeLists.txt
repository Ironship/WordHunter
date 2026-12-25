cmake_minimum_required(VERSION 3.5.1)
cmake_policy(SET CMP0069 NEW)
set(CMAKE_POLICY_DEFAULT_CMP0069 NEW)

project(slimt-sys-wrapper CXX C)

set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_POSITION_INDEPENDENT_CODE ON)
set(CMAKE_BUILD_TYPE Release CACHE STRING "" FORCE)

set(WITH_TESTS OFF CACHE BOOL "" FORCE)
set(BUILD_SHARED OFF CACHE BOOL "" FORCE)
set(BUILD_STATIC ON CACHE BOOL "" FORCE)
set(BUILD_PYTHON OFF CACHE BOOL "" FORCE)
set(BUILD_JNI OFF CACHE BOOL "" FORCE)
set(USE_BUILTIN_SENTENCEPIECE ON CACHE BOOL "" FORCE)
set(SPM_ENABLE_SHARED OFF CACHE BOOL "" FORCE)
set(SPM_ENABLE_TCMALLOC OFF CACHE BOOL "" FORCE)

set(CMAKE_C_FLAGS "${CMAKE_C_FLAGS} -fdebug-prefix-map=${SLIMT_SOURCE_DIR}=. -Wno-builtin-macro-redefined")
set(CMAKE_CXX_FLAGS "${CMAKE_CXX_FLAGS} -fdebug-prefix-map=${SLIMT_SOURCE_DIR}=. -Wno-builtin-macro-redefined")
set(CMAKE_C_FLAGS "${CMAKE_C_FLAGS} -ffunction-sections -fdata-sections -fvisibility=hidden -g0")
set(CMAKE_CXX_FLAGS "${CMAKE_CXX_FLAGS} -ffunction-sections -fdata-sections -fvisibility=hidden -fvisibility-inlines-hidden -g0")
set(CMAKE_CXX_FLAGS "${CMAKE_CXX_FLAGS} -ffp-contract=off -Wno-error -Wno-unused-command-line-argument")

if(SLIMT_X86_BASELINE AND NOT MSVC)
    set(CMAKE_C_FLAGS "${CMAKE_C_FLAGS} -march=${SLIMT_X86_BASELINE}")
    set(CMAKE_CXX_FLAGS "${CMAKE_CXX_FLAGS} -march=${SLIMT_X86_BASELINE}")
endif()

include_directories(${SLIMT_SOURCE_DIR} ${CMAKE_BINARY_DIR}/slimt)

add_subdirectory(${SLIMT_SOURCE_DIR} slimt EXCLUDE_FROM_ALL)

# Append -Wno-error after slimt's own SLIMT_COMPILE_OPTIONS (-Werror) so newer
# Android NDK Clang warnings never break the build.
if(TARGET slimt-static)
    target_compile_options(slimt-static PRIVATE -Wno-error -Wno-unused-command-line-argument)
endif()

add_library(slimt_wrapper STATIC slimt_wrapper.cpp)
target_link_libraries(slimt_wrapper PRIVATE slimt-static)
target_include_directories(slimt_wrapper PRIVATE ${SLIMT_SOURCE_DIR} ${CMAKE_BINARY_DIR}/slimt)
target_compile_options(slimt_wrapper PRIVATE -ffp-contract=off -Wno-error -Wno-unused-command-line-argument)

install(TARGETS slimt_wrapper ARCHIVE DESTINATION lib)
