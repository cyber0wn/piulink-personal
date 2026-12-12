#pragma once

#include <stdint.h>

struct PlClientPacerQueue;

extern "C" {
PlClientPacerQueue* pl_client_pacer_new();
void pl_client_pacer_free(PlClientPacerQueue* queue);
int32_t pl_client_pacer_len(const PlClientPacerQueue* queue);
void* pl_client_pacer_push(PlClientPacerQueue* queue, void* frame);
void* pl_client_pacer_pop(PlClientPacerQueue* queue);
int32_t pl_client_pacer_vsync_target(PlClientPacerQueue* queue, int32_t streamFps, int32_t displayFps);
int32_t pl_client_pacer_render_target(PlClientPacerQueue* queue, int32_t streamFps, bool noBuffering);
uint32_t pl_client_pacer_wait_ms(int32_t untilVsync);
}
