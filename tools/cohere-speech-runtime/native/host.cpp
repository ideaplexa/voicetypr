#include "host.h"
#include <algorithm>
#include <thread>
#include <vector>
#if defined(_WIN32)
#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <windows.h>
#elif defined(__APPLE__)
#include <sys/sysctl.h>
#endif

namespace cohere {
namespace {
uint32_t physical_cores() {
#if defined(_WIN32)
    DWORD length = 0;
    GetLogicalProcessorInformationEx(RelationProcessorCore, nullptr, &length);
    std::vector<uint64_t> buffer((size_t(length) + 7) / 8);
    auto base = reinterpret_cast<uint8_t *>(buffer.data());
    if (!length || !GetLogicalProcessorInformationEx(
            RelationProcessorCore, reinterpret_cast<PSYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX>(base), &length))
        return 0;
    uint32_t cores = 0;
    for (DWORD offset = 0; offset < length;) {
        const auto record = reinterpret_cast<PSYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX>(base + offset);
        if (!record->Size) return 0;
        ++cores;
        offset += record->Size;
    }
    return cores;
#elif defined(__APPLE__)
    for (const char *name : {"hw.perflevel0.physicalcpu", "hw.physicalcpu"}) {
        int value = 0;
        size_t size = sizeof(value);
        if (!sysctlbyname(name, &value, &size, nullptr, 0) && value > 0) return uint32_t(value);
    }
    return 0;
#else
    return 0;
#endif
}
}

uint32_t default_cpu_threads() {
    uint32_t cores = physical_cores();
    if (!cores) cores = std::max(1u, std::thread::hardware_concurrency());
    return std::min(cores, 8u);
}
}
