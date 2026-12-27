cmake_minimum_required(VERSION 3.20)
project(vt_cohere_native LANGUAGES C CXX ASM)

# vt_cohere_native (public headers nano.h, cohere.h) is the static library the
# worker, and any other host, links. CPU is always built. The Metal backend is
# the production build on macOS arm64: the exact configuration the spec-v1
# measurements used (command-buffer extension build, runtime profiling off).
set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_POSITION_INDEPENDENT_CODE ON)
set(VT_COHERE_UPSTREAM "" CACHE PATH "whisper.cpp checkout made by upstream/fetch.sh")
option(VT_BACKEND_METAL "Apple Metal backend" ${APPLE})
option(VT_BACKEND_VULKAN "Vulkan backend (no Nano kernels yet)" OFF)
set(VT_BACKEND_CPU ON) # always built: ggml's scheduler and host ops need it
# x86 builds stop at SSE4.2 so one binary runs on every x64 PC.
option(VT_CPU_AVX2 "Require AVX2, FMA, F16C and BMI2 on x86" OFF)
if(VT_BACKEND_METAL AND NOT APPLE)
    message(FATAL_ERROR "VT_BACKEND_METAL needs an Apple platform")
endif()
file(TO_CMAKE_PATH "${VT_COHERE_UPSTREAM}" VT_COHERE_UPSTREAM)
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

set(GGML_METAL ${VT_BACKEND_METAL} CACHE BOOL "" FORCE)
set(GGML_METAL_EMBED_LIBRARY ${VT_BACKEND_METAL} CACHE BOOL "" FORCE)
set(GGML_METAL_CB_PROFILE ${VT_BACKEND_METAL} CACHE BOOL "" FORCE)
# Also the CPU implementations of the finite-check and top-2 custom ops.
set(GGML_COHERE_RESIDENT ON CACHE BOOL "" FORCE)
if(NOT APPLE)
    set(GGML_SSE42 ON CACHE BOOL "" FORCE)
    foreach(isa AVX AVX2 BMI2 FMA F16C)
        set(GGML_${isa} ${VT_CPU_AVX2} CACHE BOOL "" FORCE)
    endforeach()
endif()
# cmake-rs replaces the Release flags under the Visual Studio generator and
# drops every /O option, which would leave ggml at /Od.
if(MSVC)
    set(CMAKE_C_FLAGS_RELEASE "/O2 /Ob2 /DNDEBUG")
    set(CMAKE_CXX_FLAGS_RELEASE "/O2 /Ob2 /DNDEBUG")
endif()
set(GGML_NATIVE OFF CACHE BOOL "" FORCE)
set(GGML_OPENMP OFF CACHE BOOL "" FORCE)
set(GGML_BACKEND_DL OFF CACHE BOOL "" FORCE)
set(GGML_CUDA OFF CACHE BOOL "" FORCE)
set(GGML_VULKAN ${VT_BACKEND_VULKAN} CACHE BOOL "" FORCE)
set(GGML_BLAS OFF CACHE BOOL "" FORCE)
set(GGML_BUILD_TESTS OFF CACHE BOOL "" FORCE)
set(GGML_BUILD_EXAMPLES OFF CACHE BOOL "" FORCE)
add_subdirectory("${VT_COHERE_UPSTREAM}/ggml" ggml)

add_library(vt_cohere_native STATIC
    bridge.cpp graph.cpp resident.cpp greedy.cpp calibration.cpp pipeline.cpp
    positional.cpp nano.cpp host.cpp)
target_include_directories(vt_cohere_native PUBLIC "${CMAKE_CURRENT_SOURCE_DIR}")
target_include_directories(vt_cohere_native PRIVATE "${VT_COHERE_UPSTREAM}/ggml/src")
target_link_libraries(vt_cohere_native PUBLIC ggml ggml-cpu)
target_compile_definitions(vt_cohere_native PUBLIC VT_COHERE_RESIDENT_ENCODER=1)
if(VT_BACKEND_METAL)
    # conditioning calls Metal directly.
    target_sources(vt_cohere_native PRIVATE conditioning.cpp)
    target_compile_definitions(vt_cohere_native PRIVATE VT_COHERE_HAS_METAL=1)
    target_link_libraries(vt_cohere_native PUBLIC ggml-metal)
endif()
if(VT_BACKEND_VULKAN)
    target_compile_definitions(vt_cohere_native PRIVATE VT_COHERE_HAS_VULKAN=1)
    target_link_libraries(vt_cohere_native PUBLIC ggml-vulkan)
endif()
if(MSVC)
    target_compile_options(vt_cohere_native PRIVATE /W3 /utf-8)
    target_compile_definitions(vt_cohere_native PRIVATE _CRT_SECURE_NO_WARNINGS)
else()
    target_compile_options(vt_cohere_native PRIVATE -Wall -Wextra -Wpedantic)
endif()
