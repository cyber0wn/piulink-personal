#pragma once

#include <stdbool.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct DecoderState DecoderState;

typedef struct {
    uint64_t enqueue_ms;
    uint32_t presentation_ms;
} PiuLinkFrameTiming;

typedef struct {
    uint32_t missing;
    bool accepted;
    bool first;
} PiuLinkFrameArrival;

enum {
    PL_DECODER_DONE,
    PL_DECODER_HWACCEL,
    PL_DECODER_HARDWARE_ZERO_COPY,
    PL_DECODER_HARDWARE_COPYBACK,
    PL_DECODER_SOFTWARE,
};

typedef struct {
    int32_t kind;
    int32_t pass;
} PiuLinkDecoderAttempt;

PiuLinkDecoderAttempt pl_client_decoder_attempt(bool allow_hardware, bool allow_software,
                                                uint8_t last_hwaccel_pass, uint32_t index);
int32_t pl_client_decoder_threads(bool hardware, int32_t cpu_count);
int32_t pl_client_decoder_capabilities(bool overridden, int32_t base, bool hardware,
                                       bool has_hwaccel, int32_t cpu_count, const char* codec);
DecoderState* pl_client_decoder_new(void);
void pl_client_decoder_free(DecoderState* state);
void pl_client_decoder_clear_pending(DecoderState* state);
void pl_client_decoder_configure(DecoderState* state, int32_t width, int32_t height);
bool pl_client_decoder_needs_resize(const DecoderState* state, int32_t width, int32_t height);
PiuLinkFrameArrival pl_client_decoder_observe(DecoderState* state, uint32_t frame, bool is_idr);
void pl_client_decoder_submitted(DecoderState* state, uint32_t frame, uint64_t enqueue_ms, uint32_t presentation_ms);
bool pl_client_decoder_pending(const DecoderState* state);
int32_t pl_client_decoder_front_number(const DecoderState* state);
bool pl_client_decoder_decoded(DecoderState* state, PiuLinkFrameTiming* timing);
bool pl_client_decoder_failed(DecoderState* state);

#ifdef __cplusplus
}
#endif
