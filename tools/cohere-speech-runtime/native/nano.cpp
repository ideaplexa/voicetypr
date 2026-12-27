#include "nano.h"
#include "host.h"
#include "internal.h"
#include "diagnostics.h"
#include "verify-cache.h"
#include "gguf.h"
#include "ggml-cpu.h"
#ifdef VT_COHERE_HAS_METAL
#include "ggml-metal.h"
#endif
#include <algorithm>
#include <chrono>
#include <cmath>
#include <cstring>
#include <cstdlib>
#include <filesystem>
#include <fstream>
#include <memory>
#include <new>
#include <utility>
#include <vector>

namespace {
using Clock = std::chrono::steady_clock;
uint64_t micros(Clock::time_point t) {
    return uint64_t(std::chrono::duration_cast<std::chrono::microseconds>(Clock::now() - t).count());
}

std::shared_ptr<cohere::Model> load_model(const char *path, uint32_t backend) {
    auto m = std::make_shared<cohere::Model>();
    m->c = {};
    m->o = {};
    auto &c = m->c;
    c.encoder_hidden = 768; c.encoder_layers = 24; c.encoder_heads = 8; c.encoder_ff = 2304;
    c.decoder_hidden = 1024; c.decoder_layers = 4; c.decoder_heads = 8; c.decoder_kv_heads = 4;
    c.decoder_head_dim = 128; c.decoder_ff = 3072; c.vocab_size = 16384; c.mel_bins = 128;
    c.subsampling_channels = 256; c.subsampling_stages = 3; c.subsampling_kernel = 3;
    c.subsampling_stride = 2; c.convolution_kernel = 9;
    c.encoder_epsilon = c.decoder_epsilon = 2.44140625e-10f; c.rope_theta = 10000;
    m->o.backend = backend;
    m->o.threads = backend == VT_COHERE_CPU ? cohere::default_cpu_threads() : 2;
    m->o.max_frames = VT_NANO_MAX_FRAMES;
    m->o.max_tokens = 512; m->o.quant_mode = VT_COHERE_NATIVE_DOT;
    ggml_context *metadata = nullptr;
    gguf_context *uf = gguf_init_from_file(path, {true, &metadata});
    struct Meta {
        gguf_context *uf; ggml_context *metadata;
        ~Meta() { if (metadata) ggml_free(metadata); if (uf) gguf_free(uf); }
    } meta{uf, metadata};
    cohere::require(uf && metadata, VT_COHERE_READ);
    m->ctx = std::make_unique<cohere::Context>(2048 * ggml_tensor_overhead());
    struct Payload { cohere::Tensor tensor; uint64_t offset; };
    std::vector<Payload> payloads;
    for (const auto &item : cohere::schema(c)) {
        const auto name = cohere::original_name(item.first);
        const auto index = gguf_find_tensor(uf, name.c_str());
        cohere::require(index >= 0, VT_COHERE_TENSOR);
        auto original = ggml_get_tensor(metadata, name.c_str());
        cohere::require(original && (original->type == GGML_TYPE_F32 || original->type == GGML_TYPE_F16 ||
                                     original->type == GGML_TYPE_Q4_K || original->type == GGML_TYPE_Q8_0),
                        VT_COHERE_TENSOR);
        int64_t dims[4] = {1, 1, 1, 1};
        const auto &shape = item.second.shape;
        const bool pointwise = item.second.matrix && shape.size() == 3 && shape[2] == 1 &&
                               original->ne[2] == 1 && original->ne[0] == int64_t(shape[1]);
        const size_t rank = pointwise ? 2 : shape.size();
        for (size_t i = 0; i < rank; ++i) {
            dims[rank - i - 1] = int64_t(shape[i]);
            cohere::require(original->ne[rank - i - 1] == int64_t(shape[i]), VT_COHERE_TENSOR);
        }
        cohere::require(!ggml_is_quantized(original->type) || (item.second.matrix && rank == 2), VT_COHERE_TENSOR);
        cohere::require(dims[0] % ggml_blck_size(original->type) == 0, VT_COHERE_TENSOR);
        auto t = ggml_new_tensor(*m->ctx, original->type, int(rank), dims);
        cohere::require(ggml_nbytes(t) == ggml_nbytes(original), VT_COHERE_TENSOR);
        m->tensors.emplace(item.first, t);
        payloads.push_back({t, gguf_get_data_offset(uf) + gguf_get_tensor_offset(uf, index)});
    }
    if (backend == VT_COHERE_CPU) {
        m->backend = ggml_backend_cpu_init();
        cohere::require(m->backend != nullptr, VT_COHERE_MEMORY);
        ggml_backend_cpu_set_n_threads(m->backend, int(m->o.threads));
    } else {
#ifdef VT_COHERE_HAS_METAL
        m->backend = ggml_backend_metal_init();
#endif
        cohere::require(m->backend != nullptr, VT_COHERE_UNSUPPORTED);
    }
    m->weights.ptr = ggml_backend_alloc_ctx_tensors(*m->ctx, m->backend);
    cohere::require(m->weights.ptr != nullptr, VT_COHERE_MEMORY);
    ggml_backend_buffer_set_usage(m->weights.ptr, GGML_BACKEND_BUFFER_USAGE_WEIGHTS);
    std::ifstream file(std::filesystem::u8path(path), std::ios::binary);
    cohere::require(bool(file), VT_COHERE_READ);
    std::vector<uint8_t> bytes(1 << 20);
    for (auto &p : payloads) {
        for (size_t off = 0; off < ggml_nbytes(p.tensor);) {
            const size_t n = std::min(bytes.size(), ggml_nbytes(p.tensor) - off);
            file.seekg(std::streamoff(p.offset + off));
            file.read(reinterpret_cast<char *>(bytes.data()), std::streamsize(n));
            cohere::require(bool(file), VT_COHERE_READ);
            ggml_backend_tensor_set(p.tensor, bytes.data(), off, n);
            off += n;
        }
    }
    return m;
}

// CTC prefix scorer over per-frame top-16 log-probabilities plus blank (spec-v1
// "prefix" drafter). Moved unchanged from the research probe; its drafts only
// choose how many positions one verifier pass checks, so output is greedy N8's.
struct PrefixScorer {
    static constexpr double NEG = -1e30;
    static double lse(double a, double b) {
        if (a < b) std::swap(a, b);
        return b <= NEG / 2 ? a : a + std::log1p(std::exp(b - a));
    }
    uint32_t T = 0;
    std::vector<double> blank, floor_;
    std::vector<int32_t> ti;
    std::vector<double> tv;
    struct State { std::vector<double> rn, rb; int32_t last = -1; bool empty = true; };
    State emitted;
    void load(const cohere::Session &s) {
        T = uint32_t(s.ctc_blank.size());
        cohere::require(s.ctc_topv.size() == size_t(T) * 16 && s.ctc_topi.size() == size_t(T) * 16, VT_COHERE_STATE);
        for (float v : s.ctc_topv) cohere::require(std::isfinite(v), VT_COHERE_COMPUTE);
        for (float v : s.ctc_blank) cohere::require(std::isfinite(v), VT_COHERE_COMPUTE);
        blank.assign(s.ctc_blank.begin(), s.ctc_blank.end());
        ti.resize(size_t(T) * 16); tv.resize(size_t(T) * 16); floor_.resize(T);
        for (uint32_t t = 0; t < T; ++t) {
            uint32_t ord[16];
            for (uint32_t j = 0; j < 16; ++j) ord[j] = j;
            const float *v = s.ctc_topv.data() + size_t(t) * 16;
            const int32_t *i = s.ctc_topi.data() + size_t(t) * 16;
            std::sort(ord, ord + 16, [&](uint32_t a, uint32_t b) { return v[a] > v[b]; });
            for (uint32_t j = 0; j < 16; ++j) { ti[size_t(t) * 16 + j] = i[ord[j]]; tv[size_t(t) * 16 + j] = v[ord[j]]; }
            floor_[t] = tv[size_t(t) * 16 + 15] - 2.0;
        }
        emitted.rn.assign(T, NEG); emitted.rb.resize(T);
        double acc = 0;
        for (uint32_t t = 0; t < T; ++t) { acc += blank[t]; emitted.rb[t] = acc; }
    }
    double y(int32_t c, uint32_t t) const {
        const int32_t *i = ti.data() + size_t(t) * 16;
        for (int j = 0; j < 16; ++j) if (i[j] == c) return tv[size_t(t) * 16 + j];
        return floor_[t];
    }
    State extend(const State &h, int32_t c) const {
        State o; o.rn.assign(T, NEG); o.rb.assign(T, NEG); o.last = c; o.empty = false;
        if (!T) return o;
        o.rn[0] = h.empty ? y(c, 0) : NEG;
        for (uint32_t t = 1; t < T; ++t) {
            const double phi = h.last == c ? h.rb[t - 1] : lse(h.rb[t - 1], h.rn[t - 1]);
            o.rn[t] = lse(o.rn[t - 1], phi) + y(c, t);
            o.rb[t] = lse(o.rb[t - 1], o.rn[t - 1]) + blank[t];
        }
        return o;
    }
    std::pair<int32_t, double> best(const State &h) const {
        if (!T) return {VT_NANO_EOS, 1.0};
        const double end = lse(h.rn[T - 1], h.rb[T - 1]);
        std::vector<double> phiA(T);
        double mx = NEG;
        for (uint32_t t = 0; t < T; ++t) { phiA[t] = lse(h.rb[t], h.rn[t]); mx = std::max(mx, phiA[t]); }
        uint32_t lo = T, hi = 0;
        for (uint32_t t = 0; t + 1 < T; ++t) if (phiA[t] > mx - 20) { lo = std::min(lo, t); hi = std::max(hi, t); }
        std::vector<int32_t> cands;
        auto add = [&](uint32_t t) {
            for (int j = 0; j < 4; ++j) {
                int32_t c = ti[size_t(t) * 16 + j];
                if (c != 16384 && std::find(cands.begin(), cands.end(), c) == cands.end()) cands.push_back(c);
            }
        };
        if (h.empty) add(0);
        if (lo <= hi) for (uint32_t t = lo; t <= hi; ++t) add(t + 1);
        double Z = end, bestv = NEG;
        int32_t bestc = VT_NANO_EOS;
        for (int32_t c : cands) {
            double psi = h.empty ? y(c, 0) : NEG;
            if (lo <= hi) for (uint32_t t = lo; t <= hi; ++t) {
                const double phi = c == h.last ? h.rb[t] : phiA[t];
                psi = lse(psi, phi + y(c, t + 1));
            }
            Z = lse(Z, psi);
            if (psi > bestv) { bestv = psi; bestc = c; }
        }
        if (end >= bestv) return {VT_NANO_EOS, std::exp(end - Z)};
        return {bestc, std::exp(bestv - Z)};
    }
    std::vector<int32_t> draft(double &conf, int length) const {
        std::vector<int32_t> d;
        State h = emitted;
        conf = 1.0;
        for (int k = 0; k < length; ++k) {
            auto [c, p] = best(h);
            if (k == 0) conf = p;
            d.push_back(c);
            if (c == VT_NANO_EOS) break;
            if (k + 1 < length) h = extend(h, c);
        }
        return d;
    }
    void accept(int32_t c) { emitted = extend(emitted, c); }
};

void setup(vt_cohere_session &s) {
    auto &v = s.value;
    v.experiment = true;
    v.encoder_execution = VT_COHERE_ENCODER_RESIDENT;
    v.greedy_policy = VT_COHERE_GREEDY_N8;
    v.subsampler_execution = VT_COHERE_SUBSAMPLER_POINTWISE;
    v.depthwise_execution = VT_COHERE_DEPTHWISE_DIRECT;
    v.frontend_layout = VT_COHERE_FRONTEND_CHANNEL_FAST;
    // The fused encoder layout and partition-1 decoder are Metal kernels; CPU keeps plain ggml ops.
#ifdef GGML_METAL_CB_PROFILE
    if (v.model->o.backend == VT_COHERE_METAL) {
        cohere::require(vt_cohere_session_encoder_layout(&s, 1) == VT_COHERE_OK, VT_COHERE_STATE);
        cohere::require(vt_cohere_session_decoder_partition(&s, 1) == VT_COHERE_OK, VT_COHERE_STATE);
    }
#endif
}

[[maybe_unused]] uint32_t draft_width() {
    static const uint32_t width = cohere::spec_width(std::getenv("VT_NANO_SPEC_WIDTH"));
    return width;
}

void ok(int32_t status) { cohere::require(status == VT_COHERE_OK, status); }

template <class F> int32_t guard(F &&f) noexcept {
    try { f(); return VT_COHERE_OK; }
    catch (const cohere::Failure &e) { return e.code; }
    catch (const std::bad_alloc &) { return VT_COHERE_MEMORY; }
    catch (...) { return VT_COHERE_COMPUTE; }
}
}

struct vt_nano {
    std::shared_ptr<cohere::Model> model;
    std::unique_ptr<cohere::Session> head;
};

extern "C" uint32_t vt_nano_backend() {
    const char *wanted = std::getenv("VT_COHERE_BACKEND");
    if (wanted && !std::strcmp(wanted, "cpu")) return VT_COHERE_CPU;
    if (wanted && !std::strcmp(wanted, "metal")) return VT_COHERE_METAL;
#ifdef VT_COHERE_HAS_METAL
    return VT_COHERE_METAL;
#else
    return VT_COHERE_CPU;
#endif
}

extern "C" int32_t vt_nano_open(const char *model_path, const char *head_weights, const char *head_bias,
                                vt_nano **out, uint32_t *spec) {
    return guard([&] {
        cohere::require(model_path && out && spec && !*out);
        *spec = 0;
        ggml_log_set([](enum ggml_log_level, const char *, void *) {}, nullptr);
#ifdef VT_COHERE_HAS_METAL
        // The measured configuration: Metal tensor ops off, whatever the environment says.
        setenv("GGML_METAL_TENSOR_DISABLE", "1", 1);
        unsetenv("GGML_METAL_TENSOR_ENABLE");
#endif
        const uint32_t backend = vt_nano_backend();
        auto nano = std::make_unique<vt_nano>();
        nano->model = load_model(model_path, backend);
        // The spec verifier is partition-1 Metal ops, so CPU ignores the draft head.
        if (backend == VT_COHERE_METAL && head_weights && head_bias) {
            auto holder = std::make_unique<cohere::Session>(nano->model);
            try {
                cohere::load_ctc_head(*holder, head_weights, head_bias);
                nano->head = std::move(holder);
                *spec = 1;
            } catch (const cohere::Failure &) {
            }
        }
        *out = nano.release();
    });
}

extern "C" int32_t vt_nano_transcribe(vt_nano *nano, const float *mel, size_t mel_count, uint32_t frames,
                                      uint32_t valid, const int32_t *prompt, uint32_t plain,
                                      const uint32_t *cancel, vt_nano_first_token_fn on_first_token,
                                      void *user, uint32_t *tokens, size_t capacity, size_t *count,
                                      vt_nano_stats *stats) {
    if (stats) *stats = {};
    if (count) *count = 0;
    return guard([&] {
        cohere::require(nano && mel && prompt && tokens && count && stats && frames <= VT_NANO_MAX_FRAMES &&
                        mel_count == size_t(frames) * VT_NANO_MEL_BINS && valid > 0 && valid <= frames &&
                        capacity >= VT_NANO_LIMIT);
        const bool spec = nano->head && !plain;
        stats->frames = frames;
        stats->spec = spec ? 1 : 0;
        vt_cohere_session s{cohere::Session(nano->model)};
        setup(s);
        // A CPU graph runs for seconds, so it also polls the word from ggml's abort callback.
        if (nano->model->o.backend == VT_COHERE_CPU) s.value.cancel_word = cancel;
        if (spec) {
            s.value.ctc_w = nano->head->ctc_w;
            s.value.ctc_b = nano->head->ctc_b;
            s.value.ctc_mode = 2;
        }
        cohere::require(!cohere::cancel_requested(cancel), VT_COHERE_CANCELLED);
        auto t = Clock::now();
        ok(vt_cohere_encode(&s, mel, mel_count, frames, valid));
        stats->encode_us = micros(t);
        cohere::require(!cohere::cancel_requested(cancel), VT_COHERE_CANCELLED);
        std::vector<vt_cohere_greedy_decision> d;
        d.reserve(VT_NANO_LIMIT);
        auto first = [&] {
            stats->first_token = 1;
            if (on_first_token) on_first_token(user);
        };
        vt_cohere_greedy_chunk chunk{};
        chunk.struct_size = sizeof(chunk);
        chunk.version = 1;
        t = Clock::now();
        if (!spec) {
            ok(vt_cohere_greedy_begin(&s, 77, prompt, VT_NANO_PROMPT, VT_NANO_EOS, VT_NANO_LIMIT, &chunk));
            ++stats->passes;
            for (;;) {
                for (uint32_t i = 0; i < chunk.count; ++i) d.push_back(chunk.decisions[i]);
                if (!d.empty() && !stats->first_token) first();
                if (chunk.stop) break;
                cohere::require(!cohere::cancel_requested(cancel), VT_COHERE_CANCELLED);
                ok(vt_cohere_greedy_next(&s, 77, 8, &chunk));
                ++stats->passes;
            }
        } else {
#ifndef GGML_METAL_CB_PROFILE
            throw cohere::Failure{VT_COHERE_STATE};
#else
            PrefixScorer ps;
            ps.load(s.value);
            ok(vt_cohere_greedy_begin(&s, 77, prompt, VT_NANO_PROMPT, VT_NANO_EOS, VT_NANO_LIMIT, &chunk));
            ++stats->passes;
            cohere::require(chunk.count == 1, VT_COHERE_STATE);
            d.push_back(chunk.decisions[0]);
            first();
            std::vector<int32_t> h{int32_t(chunk.decisions[0].token)};
            bool stop = chunk.stop != 0;
            if (!stop) ps.accept(h.back());
            const uint32_t width = draft_width();
            while (!stop) {
                cohere::require(!cohere::cancel_requested(cancel), VT_COHERE_CANCELLED);
                double conf = 0;
                const auto draft = ps.draft(conf, int(width) - 1);
                uint32_t k = conf >= 0.7 ? width : conf >= 0.35 ? std::min(width, 2u) : 1u;
                k = std::min<uint32_t>(k, uint32_t(draft.size()) + 1);
                k = std::min<uint32_t>(k, VT_NANO_LIMIT - uint32_t(d.size()));
                int32_t window[8] = {};
                window[0] = h.back();
                for (uint32_t j = 1; j < k; ++j) window[j] = draft[j - 1];
                int32_t raw[8][4] = {};
                // The persistent graph; rebuild-per-pass is the reference it must match.
                if (s.value.decoder_partition == 1) cohere::verify_cached(s.value, window, k, raw);
                else cohere::verify_positions(s.value, window, k, 1, raw, true);
                ++stats->passes;
                uint32_t a = 1;
                while (a < k && raw[a - 1][3] == 0 && raw[a - 1][0] == window[a]) ++a;
                for (uint32_t j = 0; j < a; ++j)
                    cohere::require(raw[j][3] == 0 && raw[j][0] >= 0 &&
                                        uint32_t(raw[j][0]) < nano->model->c.vocab_size,
                                    VT_COHERE_COMPUTE);
                s.value.position += a;
                for (uint32_t j = 0; j < a; ++j) {
                    ++stats->accepted;
                    vt_cohere_greedy_decision x{};
                    std::memcpy(&x, raw[j], 16);
                    d.push_back(x);
                    h.push_back(raw[j][0]);
                    if (uint32_t(raw[j][0]) == VT_NANO_EOS || d.size() == VT_NANO_LIMIT) { stop = true; break; }
                    ps.accept(raw[j][0]);
                }
            }
#endif
        }
        stats->decode_us = micros(t);
        cohere::require(d.size() < VT_NANO_LIMIT || d.back().token == VT_NANO_EOS, VT_COHERE_LIMIT);
        size_t n = 0;
        for (const auto &x : d) if (x.token != VT_NANO_EOS) tokens[n++] = x.token;
        *count = n;
        stats->tokens = uint32_t(d.size());
    });
}

extern "C" int32_t vt_nano_verify_parity(vt_nano *nano, const float *mel, size_t mel_count, uint32_t frames,
                                         uint32_t valid, const int32_t *prompt, uint32_t *compared) {
    if (compared) *compared = 0;
#ifndef GGML_METAL_CB_PROFILE
    (void)nano; (void)mel; (void)mel_count; (void)frames; (void)valid; (void)prompt;
    return VT_COHERE_UNSUPPORTED;
#else
    return guard([&] {
        cohere::require(nano && mel && prompt && compared && frames <= VT_NANO_MAX_FRAMES &&
                        mel_count == size_t(frames) * VT_NANO_MEL_BINS && valid > 0 && valid <= frames);
        cohere::require(nano->model->o.backend == VT_COHERE_METAL, VT_COHERE_UNSUPPORTED);
        vt_cohere_session s{cohere::Session(nano->model)};
        setup(s);
        ok(vt_cohere_encode(&s, mel, mel_count, frames, valid));
        vt_cohere_greedy_chunk chunk{};
        chunk.struct_size = sizeof(chunk);
        chunk.version = 1;
        ok(vt_cohere_greedy_begin(&s, 77, prompt, VT_NANO_PROMPT, VT_NANO_EOS, VT_NANO_LIMIT, &chunk));
        auto &v = s.value;
        // Any tokens make a valid self-KV history; both verifiers read the same one.
        auto token = [](uint32_t i) { return int32_t(512 + i * 37 % 8000); };
        uint32_t filled = v.position;
        // Both sides of each bucket edge, then back down so earlier entries rerun.
        // With k = 3 this also overflows the cap and evicts live graphs.
        for (uint32_t position : {6u, 50u, 124u, 128u, 129u, 300u, 400u, 300u, 129u, 128u, 50u, 6u}) {
            while (filled < position) {
                const uint32_t n = std::min(8u, position - filled);
                int32_t fill[8], raw[8][4];
                for (uint32_t j = 0; j < n; ++j) fill[j] = token(filled + j);
                v.position = filled;
                cohere::verify_positions(v, fill, n, 1, raw, true);
                filled += n;
            }
            v.position = position;
            for (uint32_t k : {1u, 2u, 3u, 4u}) {
                int32_t window[8], other[8], fresh[8][4], cached[8][4], scratch[8][4];
                for (uint32_t j = 0; j < k; ++j) {
                    window[j] = token(position * 3 + j);
                    other[j] = token(position * 5 + j + 1);
                }
                cohere::verify_positions(v, window, k, 1, fresh, true);
                // Twice, so a graph built here is also checked on its rerun. The
                // other window first overwrites the KV rows, so a cached pass
                // that failed to write its own would not match.
                for (int pass = 0; pass < 2; ++pass) {
                    cohere::verify_positions(v, other, k, 1, scratch, true);
                    cohere::verify_cached(v, window, k, cached);
                    cohere::require(std::memcmp(fresh, cached, size_t(k) * 16) == 0, VT_COHERE_COMPUTE);
                    *compared += k;
                }
                cohere::require(v.verify_cache.size() <= cohere::VERIFY_CACHE_CAP, VT_COHERE_STATE);
            }
        }
        ok(vt_cohere_session_reset(&s));
        cohere::require(v.verify_cache.empty(), VT_COHERE_STATE);
    });
#endif
}

extern "C" int32_t vt_verify_cache_selftest() {
    return guard([] {
        struct Key { uint32_t k, span; };
        std::vector<std::shared_ptr<Key>> cache;
        auto add = [&](uint32_t k, uint32_t span) {
            cohere::verify_make_room(cache);
            cache.push_back(std::make_shared<Key>(Key{k, span}));
        };
        for (uint32_t span = 128; span <= 384; span += 128)
            for (uint32_t k = 1; k <= 4; ++k) add(k, span);
        cohere::require(cache.size() == cohere::VERIFY_CACHE_CAP, VT_COHERE_STATE);
        cohere::require(!cohere::verify_find(cache, 1, 512), VT_COHERE_STATE);
        cohere::require(cohere::verify_find(cache, 1, 128) && cache.back()->k == 1 && cache.back()->span == 128,
                        VT_COHERE_STATE);
        add(1, 512);
        cohere::require(cache.size() == cohere::VERIFY_CACHE_CAP && cohere::verify_find(cache, 1, 128) &&
                            !cohere::verify_find(cache, 2, 128),
                        VT_COHERE_STATE);
        cohere::require(cohere::verify_span(128, 512) == 128 && cohere::verify_span(129, 512) == 256 &&
                            cohere::verify_span(500, 512) == 512,
                        VT_COHERE_STATE);
        cohere::require(cohere::spec_width(nullptr) == 4 && cohere::spec_width("") == 4 &&
                            cohere::spec_width("x") == 4 && cohere::spec_width("2x") == 4 &&
                            cohere::spec_width("0") == 1 && cohere::spec_width("-3") == 1 &&
                            cohere::spec_width("6") == 6 && cohere::spec_width("99999999999999999999") == 8,
                        VT_COHERE_STATE);
    });
}

extern "C" void vt_nano_free(vt_nano *nano) {
    try { delete nano; } catch (...) {}
}
