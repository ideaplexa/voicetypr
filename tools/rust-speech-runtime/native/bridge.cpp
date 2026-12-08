#include "parakeet.cpp"
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <exception>

static void discard_log(enum ggml_log_level, const char *, void *) {}

extern "C" {
void * vs_load(const char * file, int gpu) {
    try {
        parakeet_log_set(discard_log, nullptr);
        ggml_set_abort_callback([](const char *) {
            std::fputs("NATIVE_ABORT\n", stderr);
            std::_Exit(3);
        });
        std::set_terminate([]() {
            std::fputs("NATIVE_TERMINATE\n", stderr);
            std::_Exit(4);
        });
        auto params = parakeet_context_default_params();
        params.use_gpu = gpu != 0;
        auto * ctx = parakeet_init_from_file_with_params(file, params);
        if (!ctx) return nullptr;
        bool has_gpu = false;
        for (auto backend : ctx->state->backends) {
            auto type = ggml_backend_dev_type(ggml_backend_get_device(backend));
            has_gpu |= type == GGML_BACKEND_DEVICE_TYPE_GPU || type == GGML_BACKEND_DEVICE_TYPE_IGPU;
        }
        if (has_gpu != (gpu != 0)) {
            parakeet_free(ctx);
            return nullptr;
        }
        return ctx;
    } catch (...) { return nullptr; }
}

void vs_free(void * ptr) {
    if (ptr) parakeet_free(static_cast<parakeet_context *>(ptr));
}

int vs_prepare(void * ptr, const float * samples, int count, int threads) {
    try {
        auto & ctx = *static_cast<parakeet_context *>(ptr);
        auto & state = *ctx.state;
        parakeet_reset_state(&state);
        state.result_all.clear();
        if (parakeet_pcm_to_mel_with_state(&ctx, &state, samples, count, threads)) return -1;
        state.n_audio_ctx = state.mel.n_len;
        if (!parakeet_ensure_encode_sched(ctx, state, state.n_audio_ctx)) return -1;
        if (!parakeet_encode_internal(ctx, state, 0, threads, nullptr, nullptr)) return -1;
        return state.n_frames;
    } catch (...) { return -1; }
}

int vs_predict(void * ptr, int token, int threads) {
    try {
        auto & ctx = *static_cast<parakeet_context *>(ptr);
        auto & state = *ctx.state;
        state.batch.n_tokens = 1;
        state.batch.token[0] = token;
        state.batch.logits[0] = 1;
        state.batch.i_time[0] = 0;
        return parakeet_predict(ctx, state, state.batch, threads, nullptr, nullptr) ? 0 : -1;
    } catch (...) { return -1; }
}

int vs_joint(void * ptr, int frame, int threads, float * out, int length) {
    try {
        auto & ctx = *static_cast<parakeet_context *>(ptr);
        auto & state = *ctx.state;
        if (frame < 0 || frame >= state.n_frames) return -1;
        state.batch.n_tokens = 1;
        state.batch.i_time[0] = frame;
        state.batch.logits[0] = 1;
        if (!parakeet_joint(ctx, state, state.batch, threads, nullptr, nullptr)) return -1;
        if (length != static_cast<int>(state.logits.size())) return -1;
        std::memcpy(out, state.logits.data(), length * sizeof(float));
        return 0;
    } catch (...) { return -1; }
}

int vs_config(void * ptr, int * values, int capacity) {
    auto & ctx = *static_cast<parakeet_context *>(ptr);
    const auto & durations = ctx.model.tdt_durations;
    if (capacity < 3 + static_cast<int>(durations.size())) return -1;
    values[0] = ctx.vocab.token_blank;
    values[1] = ctx.model.hparams.n_max_tokens;
    values[2] = static_cast<int>(durations.size());
    for (size_t i = 0; i < durations.size(); ++i) values[3 + i] = durations[i];
    return 0;
}

int vs_piece(void * ptr, int token, bool first, char * out, int capacity) {
    try {
        auto & ctx = *static_cast<parakeet_context *>(ptr);
        if (token < 0 || token >= ctx.vocab.token_blank) return -1;
        const char * piece = parakeet_token_to_str(&ctx, token);
        if (!piece) return -1;
        std::string text = sentencepiece_piece_to_text(piece, first);
        if (text.size() >= static_cast<size_t>(capacity)) return -1;
        std::memcpy(out, text.data(), text.size());
        return static_cast<int>(text.size());
    } catch (...) { return -1; }
}

int vs_native(void * ptr, const float * samples, int count, int threads, int * out, int capacity) {
    try {
        auto & ctx = *static_cast<parakeet_context *>(ptr);
        auto params = parakeet_full_default_params(PARAKEET_SAMPLING_GREEDY);
        params.n_threads = threads;
        if (parakeet_full(&ctx, params, samples, count)) return -1;
        const auto & tokens = ctx.state->decoded_tokens;
        if (tokens.size() > static_cast<size_t>(capacity)) return -1;
        std::copy(tokens.begin(), tokens.end(), out);
        return static_cast<int>(tokens.size());
    } catch (...) { return -1; }
}
}
