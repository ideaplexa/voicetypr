#pragma once
// Keying and eviction of the persistent verifier graphs, and the draft width.
// Pure logic, so it is tested without a model (vt_verify_cache_selftest).
#include <algorithm>
#include <cstddef>
#include <cstdint>
#include <cstdlib>
#include <memory>
#include <vector>

namespace cohere {
// Self-KV rows a cached graph reads are fixed at build time, so one graph serves
// one (k, span bucket). Its attention kernels cover row counts [tmin, span].
constexpr uint32_t verify_span(uint32_t need, uint32_t capacity) {
    const uint32_t bucket = (need + 127) / 128 * 128;
    return bucket < capacity ? bucket : capacity;
}
constexpr uint32_t verify_tmin(uint32_t span) { return span > 136 ? span - 135 : 1; }
// Every pass keyed to a bucket starts at or after that bucket's tmin, which is
// why a graph must never serve a lower bucket.
constexpr bool verify_bounds_hold() {
    for (uint32_t k = 1; k <= 8; ++k)
        for (uint32_t position = 0; position + k <= 512; ++position) {
            const uint32_t need = position + k, span = verify_span(need, 512);
            if (need > span || verify_tmin(span) > position + 1) return false;
        }
    return true;
}
static_assert(verify_bounds_hold(), "verifier span bucket bounds");

// Up to four k values over four span buckets per take; positions only grow, so
// the least recently used entry belongs to a bucket already left behind.
constexpr size_t VERIFY_CACHE_CAP = 12;

// Entries are kept least recently used first.
template <class T>
std::shared_ptr<T> verify_find(std::vector<std::shared_ptr<T>> &cache, uint32_t k, uint32_t span) {
    for (auto it = cache.begin(); it != cache.end(); ++it)
        if ((*it)->k == k && (*it)->span == span) {
            std::rotate(it, it + 1, cache.end());
            return cache.back();
        }
    return nullptr;
}
// Called before building, so the cap also bounds the peak.
template <class T>
void verify_make_room(std::vector<std::shared_ptr<T>> &cache) {
    while (cache.size() >= VERIFY_CACHE_CAP) cache.erase(cache.begin());
}

// VT_NANO_SPEC_WIDTH: the most positions one verifier pass checks, 1..8.
inline uint32_t spec_width(const char *text) {
    if (!text || !*text) return 4;
    char *end = nullptr;
    const long value = std::strtol(text, &end, 10);
    if (*end) return 4;
    return uint32_t(std::min(8L, std::max(1L, value)));
}
}
