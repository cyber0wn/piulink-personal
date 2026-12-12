#pragma once

#include <stdbool.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct {
    uint32_t phase;
    uint32_t drop_end_ms;
    bool started;
    bool dropping;
} PiuLinkAudioRecovery;

typedef struct {
    bool set_priority;
    bool play;
    bool drop_ended;
} PiuLinkAudioSample;

typedef struct {
    int32_t (*pending_ms)(void);
    bool (*stopped)(void*);
    uint32_t (*queued_bytes)(void*);
    void (*delay_ms)(uint32_t);
    void (*enqueue)(void*, uint32_t);
} PiuLinkSdlAudioOps;

PiuLinkAudioSample pl_client_audio_begin(PiuLinkAudioRecovery* state, uint32_t now_ms, bool muted);
bool pl_client_audio_should_retry(const PiuLinkAudioRecovery* state);
void pl_client_audio_reinitialized(PiuLinkAudioRecovery* state, uint32_t start_ms, uint32_t stop_ms);
bool pl_client_audio_sdl_submit(const PiuLinkSdlAudioOps* ops, void* device, uint32_t packet_bytes, uint32_t written_bytes);

#ifdef __cplusplus
}
#endif
