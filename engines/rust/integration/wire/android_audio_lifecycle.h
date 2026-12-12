#ifndef PIULINK_ANDROID_AUDIO_LIFECYCLE_H
#define PIULINK_ANDROID_AUDIO_LIFECYCLE_H
#include <stdbool.h>
#include <stdint.h>
enum {
    PL_AUDIO_INIT = 0,
    PL_AUDIO_START_CALLBACK = 1,
    PL_AUDIO_START_RECEIVE = 2,
    PL_AUDIO_START_DECODER = 3,
    PL_AUDIO_IS_DIRECT_SUBMIT = 4,
    PL_AUDIO_STOP_CALLBACK = 5,
    PL_AUDIO_INTERRUPT_RECEIVE = 6,
    PL_AUDIO_SIGNAL_QUEUE_SHUTDOWN = 7,
    PL_AUDIO_INTERRUPT_DECODER = 8,
    PL_AUDIO_JOIN_RECEIVE = 9,
    PL_AUDIO_JOIN_DECODER = 10,
    PL_AUDIO_CLEANUP = 11
};
int32_t pl_audio_stream_start(void *ctx, int32_t (*step)(void *, int32_t));
void pl_audio_stream_stop(void *ctx, int32_t (*step)(void *, int32_t));
#endif
