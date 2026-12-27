#pragma once
#include <cstdint>
#ifdef _MSC_VER
#include <intrin.h>
#endif

namespace cohere {
/* The caller-owned cancel word, written with release ordering by another thread.
 * It is a plain integer at this boundary, so it is read with the compiler's atomics. */
inline bool cancel_requested(const uint32_t *flag) {
    if (!flag) return false;
#ifdef _MSC_VER
    // OR with 0 is MSVC's atomic read; the word itself is never const storage.
    return _InterlockedOr(reinterpret_cast<volatile long *>(const_cast<uint32_t *>(flag)), 0) != 0;
#else
    return __atomic_load_n(flag, __ATOMIC_ACQUIRE) != 0;
#endif
}
/* CPU backend default: one thread per physical core (performance cores on Apple), at most 8. */
uint32_t default_cpu_threads();
}
