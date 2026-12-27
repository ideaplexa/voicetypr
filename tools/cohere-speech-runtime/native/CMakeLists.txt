cmake_minimum_required(VERSION 3.20)
project(vt_cohere_native LANGUAGES C CXX ASM)

# The Metal backend is the production build of the Nano runtime: the exact
# configuration the spec-v1 measurements used (resident encoder, command-buffer
# extension build, runtime profiling off), shipped for macOS arm64. Without it
# only the backend-neutral sources build; there is no worker for them yet.
set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_POSITION_INDEPENDENT_CODE ON)
set(VT_COHERE_UPSTREAM "" CACHE PATH "whisper.cpp checkout made by upstream/fetch.sh")
option(VT_BACKEND_METAL "Apple Metal backend" ${APPLE})
option(VT_BACKEND_VULKAN "Vulkan backend (no Nano kernels yet)" OFF)
set(VT_BACKEND_CPU ON) # always built: ggml's scheduler and host ops need it
if(VT_BACKEND_METAL AND NOT APPLE)
    message(FATAL_ERROR "VT_BACKEND_METAL needs an Apple platform")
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

set(GGML_METAL ${VT_BACKEND_METAL} CACHE BOOL "" FORCE)
set(GGML_METAL_EMBED_LIBRARY ${VT_BACKEND_METAL} CACHE BOOL "" FORCE)
set(GGML_METAL_CB_PROFILE ${VT_BACKEND_METAL} CACHE BOOL "" FORCE)
set(GGML_COHERE_RESIDENT ${VT_BACKEND_METAL} CACHE BOOL "" FORCE)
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
    positional.cpp)
target_include_directories(vt_cohere_native PUBLIC "${CMAKE_CURRENT_SOURCE_DIR}")
target_include_directories(vt_cohere_native PRIVATE "${VT_COHERE_UPSTREAM}/ggml/src")
target_link_libraries(vt_cohere_native PUBLIC ggml ggml-cpu)
if(VT_BACKEND_METAL)
    # conditioning and the Nano entry points call Metal directly.
    target_sources(vt_cohere_native PRIVATE conditioning.cpp nano.cpp)
    target_compile_definitions(vt_cohere_native PUBLIC VT_COHERE_RESIDENT_ENCODER=1)
    target_compile_definitions(vt_cohere_native PRIVATE VT_COHERE_HAS_METAL=1)
    target_link_libraries(vt_cohere_native PUBLIC ggml-metal)
endif()
if(VT_BACKEND_VULKAN)
    target_compile_definitions(vt_cohere_native PRIVATE VT_COHERE_HAS_VULKAN=1)
    target_link_libraries(vt_cohere_native PUBLIC ggml-vulkan)
endif()
target_compile_options(vt_cohere_native PRIVATE -Wall -Wextra -Wpedantic)
