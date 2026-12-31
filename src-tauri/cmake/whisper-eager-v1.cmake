if(NOT (APPLE OR WIN32) OR NOT PROJECT_NAME STREQUAL "whisper.cpp")
    return()
endif()
get_filename_component(out "$ENV{OUT_DIR}" REALPATH)
get_filename_component(actual "${CMAKE_CURRENT_SOURCE_DIR}" REALPATH)
set(source "${actual}/src/whisper.cpp")
get_filename_component(real_source "${source}" REALPATH)
if(NOT DEFINED ENV{OUT_DIR} OR NOT actual STREQUAL "${out}/whisper.cpp" OR NOT real_source STREQUAL source)
    message(FATAL_ERROR "Whisper patches require the whisper-rs-sys OUT_DIR copy")
endif()
set(patch "${CMAKE_CURRENT_LIST_DIR}/whisper-eager-v1.patch")
execute_process(COMMAND "${CMAKE_COMMAND}" -E echo "cargo:rerun-if-changed=${CMAKE_CURRENT_LIST_FILE}")
execute_process(COMMAND "${CMAKE_COMMAND}" -E echo "cargo:rerun-if-changed=${patch}")
execute_process(COMMAND "${CMAKE_COMMAND}" -E echo "cargo:rerun-if-env-changed=CMAKE_PROJECT_INCLUDE")
file(SHA256 "${source}" digest)
set(eager_sha "251b6750238e33e0034db321ef96419b8116c13f93b09f7353170d2c17da8059")
# Only the pre-gain probe can stop at the first positive frame. Keep the
# native recurrent state intact and run the usual scheduler cleanup on exit.
if(APPLE)
    set(probe_sha "9503fafaef903320479cdd90c14bf1a9df704c504a344e8a00e18e337cf0fcd8")
else()
    set(probe_sha "5a316085cfed4b31401803a435a6dd6e5c12f355a6d3d2b5618c8b51b24ef07e")
endif()
if(digest STREQUAL probe_sha)
    return()
endif()
# whisper-rs-sys copies its sources into OUT_DIR only once, so a copy patched by an
# earlier patch revision is restored from the crate's pristine source first.
set(stock_sha "d1e041704c12e20b8eb9596632db3b3b31046348dbb0e493f8a5ab8edd5f4376")
set(vad_sha "df8c01bd598eed9d14e35def1696ee7e396caa70a5fe0e6322092252fd1bcf38")
if(NOT digest STREQUAL stock_sha AND NOT (APPLE AND (digest STREQUAL vad_sha OR digest STREQUAL eager_sha)))
    set(pristine "$ENV{CARGO_MANIFEST_DIR}/whisper.cpp/src/whisper.cpp")
    if(NOT DEFINED ENV{CARGO_MANIFEST_DIR} OR NOT EXISTS "${pristine}")
        message(FATAL_ERROR "Whisper eager patch cannot find pristine whisper.cpp")
    endif()
    file(SHA256 "${pristine}" pristine_digest)
    if(NOT pristine_digest STREQUAL stock_sha)
        message(FATAL_ERROR "Unsupported pristine whisper.cpp for Whisper eager patch")
    endif()
    execute_process(COMMAND "${CMAKE_COMMAND}" -E copy "${pristine}" "${source}" RESULT_VARIABLE copied)
    if(NOT copied EQUAL 0)
        message(FATAL_ERROR "Could not restore pristine whisper.cpp")
    endif()
    file(SHA256 "${source}" digest)
    if(NOT digest STREQUAL stock_sha)
        message(FATAL_ERROR "Could not restore pristine whisper.cpp")
    endif()
endif()
if(APPLE AND NOT digest STREQUAL eager_sha)
    include("${CMAKE_CURRENT_LIST_DIR}/vad-cpu-only-v1.cmake")
    execute_process(COMMAND /usr/bin/patch --batch --forward -p1 -i "${patch}"
        WORKING_DIRECTORY "${actual}" RESULT_VARIABLE result)
    if(NOT result EQUAL 0)
        message(FATAL_ERROR "Could not apply the pinned Whisper eager patch")
    endif()
    file(SHA256 "${source}" digest)
    if(NOT digest STREQUAL eager_sha)
        message(FATAL_ERROR "Whisper eager patch postimage mismatch")
    endif()
endif()

file(READ "${source}" text)
string(REPLACE "bool whisper_vad_detect_speech(" [=[static thread_local float voicetypr_next_vad_threshold = 0.0f;
extern "C" void voicetypr_vad_stop_at_v1(float threshold) {
    voicetypr_next_vad_threshold = threshold;
}

bool whisper_vad_detect_speech(]=] text "${text}")
string(REPLACE "    int n_chunks = n_samples / vctx->n_window;" [=[    const float stop_at = voicetypr_next_vad_threshold;
    voicetypr_next_vad_threshold = 0.0f;
    int n_chunks = n_samples / vctx->n_window;]=] text "${text}")
string(REPLACE "        ggml_backend_tensor_get(prob, &vctx->probs[i], 0, sizeof(float));" [=[        ggml_backend_tensor_get(prob, &vctx->probs[i], 0, sizeof(float));
        if (stop_at > 0.0f && vctx->probs[i] >= stop_at) {
            vctx->probs.resize(i + 1);
            break;
        }]=] text "${text}")
string(SHA256 patched_digest "${text}")
if(NOT patched_digest STREQUAL probe_sha)
    message(FATAL_ERROR "VAD threshold patch postimage mismatch")
endif()
file(WRITE "${source}" "${text}")
