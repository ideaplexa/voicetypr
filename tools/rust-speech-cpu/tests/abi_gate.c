#include "vt_speech.h"
#include <stdio.h>
#include <stdlib.h>

#define REQUIRE(x) do { if (!(x)) return __LINE__; } while (0)

int main(int argc, char **argv) {
    vt_speech_options_v1 opt = { sizeof opt, 1, VT_ROWQ8, VT_GGML_PINNED, VT_AUTO, 16000 };
    vt_speech_info_v1 info = { sizeof info, 1, 0, 0 };
    vt_speech_summary_v1 summary = { sizeof summary, 1, 0, 0, 0, 0, 0, {0,0,0} };
    vt_speech_handle *m = NULL, *s = NULL, *second = NULL;
    opt.version = 0;
    REQUIRE(vt_speech_v1_load(NULL, 0, &opt, &m, &info) == VT_VERSION && !m);
    opt.version = 1;
    REQUIRE(vt_speech_v1_load(NULL, 0, &opt, &m, &info) == VT_MODEL && !m);
    vt_speech_options_v2 threaded = { { sizeof threaded, 2, VT_ROWQ8, VT_GGML_PINNED, VT_AUTO, 16000 }, 3 };
    REQUIRE(vt_speech_v1_load(NULL, 0, &threaded.base, &m, &info) == VT_ARGUMENT && !m);
    threaded.threads = 1;
    REQUIRE(vt_speech_v1_load(NULL, 0, &threaded.base, &m, &info) == VT_MODEL && !m);
    if (argc == 1) return 0;
    REQUIRE(argc == 2);
    FILE *f = fopen(argv[1], "rb");
    REQUIRE(f && fseek(f, 0, SEEK_END) == 0);
    long n = ftell(f);
    REQUIRE(n > 0 && fseek(f, 0, SEEK_SET) == 0);
    void *data = malloc((size_t)n);
    REQUIRE(data && fread(data, 1, (size_t)n, f) == (size_t)n && fclose(f) == 0);
    REQUIRE(vt_speech_v1_load(data, (uint64_t)n, &opt, &m, &info) == VT_OK && m);
    free(data);
    REQUIRE(info.precision == VT_ROWQ8 && info.backend != VT_AUTO);
    REQUIRE(vt_speech_v1_session(m, 42, &s) == VT_OK && s);
    REQUIRE(vt_speech_v1_session(m, 43, &second) == VT_OK && second);
    vt_speech_v1_free(m);
    REQUIRE(vt_speech_v1_feed(s, 43, NULL, 0, 0) == VT_GENERATION);
    REQUIRE(vt_speech_v1_feed(s, 42, NULL, 16001, 0) == VT_LIMIT);
    REQUIRE(vt_speech_v1_result(s, 42, &summary, NULL, 0, NULL, 0, NULL, 0) == VT_PENDING);
    REQUIRE(vt_speech_v1_cancel(second, 43) == VT_OK);
    REQUIRE(vt_speech_v1_feed(second, 43, NULL, 0, 1) == VT_CANCELLED);
    float pcm[4096] = {0};
    REQUIRE(vt_speech_v1_feed(s, 42, pcm, 2048, 0) == VT_OK);
    REQUIRE(vt_speech_v1_feed(s, 42, pcm + 2048, 2048, 1) == VT_OK);
    REQUIRE(vt_speech_v1_result(s, 42, &summary, NULL, 0, NULL, 0, NULL, 0) == VT_BUFFER);
    REQUIRE(summary.step_count > 0 && summary.generation == 42);
    uint8_t *text = malloc(summary.text_bytes);
    uint32_t *tokens = calloc(summary.token_count, sizeof *tokens);
    vt_speech_step_v1 *steps = calloc(summary.step_count, sizeof *steps);
    REQUIRE(vt_speech_v1_result(s, 42, &summary, text, summary.text_bytes, tokens,
        summary.token_count, steps, summary.step_count) == VT_OK);
    free(steps); free(tokens); free(text);
    REQUIRE(vt_speech_v1_feed(s, 42, NULL, 0, 1) == VT_STATE);
    REQUIRE(vt_speech_v1_cancel(s, 42) == VT_OK);
    REQUIRE(vt_speech_v1_result(s, 42, &summary, NULL, 0, NULL, 0, NULL, 0) == VT_CANCELLED);
    vt_speech_v1_free(s); vt_speech_v1_free(second); vt_speech_v1_free(NULL);
    return 0;
}
