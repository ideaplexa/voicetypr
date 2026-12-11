#pragma once
#include "internal.h"
#include <chrono>
namespace cohere {
template<class Compute,class Completed>
uint64_t calibration_compute(uint32_t repeats,Compute compute,Completed completed) {
    const auto start=std::chrono::steady_clock::now();
    for(uint32_t i=0;i<repeats;++i)require(compute()==GGML_STATUS_SUCCESS,VT_COHERE_COMPUTE);
    const auto ns=std::chrono::duration_cast<std::chrono::nanoseconds>(std::chrono::steady_clock::now()-start).count();
    require(completed(),VT_COHERE_COMPUTE);
    return uint64_t(ns);
}
}
