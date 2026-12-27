#pragma once
#include <atomic>
#include <cstdint>

namespace cohere {
/* The caller-owned cancel word, written with release ordering by another thread. */
inline bool cancel_requested(const uint32_t *flag) {
    return flag && reinterpret_cast<const std::atomic<uint32_t> *>(flag)->load(std::memory_order_acquire) != 0;
}
/* CPU backend default: one thread per physical core (performance cores on Apple), at most 8. */
uint32_t default_cpu_threads();
}
