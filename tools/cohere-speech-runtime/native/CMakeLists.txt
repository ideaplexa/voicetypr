cmake_minimum_required(VERSION 3.20)
project(vt_cohere_native LANGUAGES C CXX ASM)

# Production build of the Nano Metal runtime: the exact configuration the
# spec-v1 measurements used (resident encoder, command-buffer extension build,
# runtime profiling off). macOS arm64 only.
set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_POSITION_INDEPENDENT_CODE ON)
set(VT_COHERE_UPSTREAM "" CACHE PATH "whisper.cpp checkout made by upstream/fetch.sh")
if(NOT APPLE OR NOT CMAKE_SYSTEM_PROCESSOR MATCHES "arm64|aarch64")
    message(FATAL_ERROR "The Nano Metal runtime builds only for macOS arm64")
endif()
if(NOT EXISTS "${VT_COHERE_UPSTREAM}/ggml/CMakeLists.txt")
    message(FATAL_ERROR "VT_COHERE_UPSTREAM must name the pinned whisper.cpp checkout")
endif()
find_package(Python3 REQUIRED COMPONENTS Interpreter)
execute_process(COMMAND "${Python3_EXECUTABLE}" "${CMAKE_CURRENT_SOURCE_DIR}/verify-resident-upstream.py"
    "${VT_COHERE_UPSTREAM}" 1 RESULT_VARIABLE VT_COHERE_VERIFIED)
if(NOT VT_COHERE_VERIFIED EQUAL 0)
    message(FATAL_ERROR "The upstream checkout is not the pinned, patched, hash-verified tree")
endif()
set_property(DIRECTORY APPEND PROPERTY CMAKE_CONFIGURE_DEPENDS
    "${CMAKE_CURRENT_SOURCE_DIR}/resident-upstream-hashes.json"
    "${CMAKE_CURRENT_SOURCE_DIR}/verify-resident-upstream.py")

set(GGML_METAL ON CACHE BOOL "" FORCE)
set(GGML_METAL_EMBED_LIBRARY ON CACHE BOOL "" FORCE)
set(GGML_METAL_CB_PROFILE ON CACHE BOOL "" FORCE)
set(GGML_COHERE_RESIDENT ON CACHE BOOL "" FORCE)
set(GGML_NATIVE OFF CACHE BOOL "" FORCE)
set(GGML_OPENMP OFF CACHE BOOL "" FORCE)
set(GGML_BACKEND_DL OFF CACHE BOOL "" FORCE)
set(GGML_CUDA OFF CACHE BOOL "" FORCE)
set(GGML_VULKAN OFF CACHE BOOL "" FORCE)
set(GGML_BLAS OFF CACHE BOOL "" FORCE)
set(GGML_BUILD_TESTS OFF CACHE BOOL "" FORCE)
set(GGML_BUILD_EXAMPLES OFF CACHE BOOL "" FORCE)
add_subdirectory("${VT_COHERE_UPSTREAM}/ggml" ggml)

add_library(vt_cohere_native STATIC
    bridge.cpp graph.cpp resident.cpp greedy.cpp calibration.cpp pipeline.cpp
    conditioning.cpp positional.cpp nano.cpp)
target_include_directories(vt_cohere_native PUBLIC "${CMAKE_CURRENT_SOURCE_DIR}")
target_include_directories(vt_cohere_native PRIVATE "${VT_COHERE_UPSTREAM}/ggml/src")
target_compile_definitions(vt_cohere_native PUBLIC VT_COHERE_RESIDENT_ENCODER=1)
target_compile_definitions(vt_cohere_native PRIVATE VT_COHERE_HAS_METAL=1)
target_link_libraries(vt_cohere_native PUBLIC ggml ggml-cpu ggml-metal)
target_compile_options(vt_cohere_native PRIVATE -Wall -Wextra -Wpedantic)
