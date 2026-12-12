#ifndef PIULINK_STREAM_SETTINGS_H
#define PIULINK_STREAM_SETTINGS_H

#include <stdbool.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define PL_STREAM_MODE_CAPACITY 12

typedef struct {
    int32_t width;
    int32_t height;
    int32_t fps;
} PLStreamMode;

// Returns the number of unique modes written to output.
int32_t pl_android_stream_mode_choices(int32_t width, int32_t height,
                                       int32_t fps, bool frame_rates,
                                       PLStreamMode (*output)[PL_STREAM_MODE_CAPACITY]);

// Returns 1 for an exact acknowledgment, 0 while waiting, or -1 for failure.
int32_t pl_android_stream_bitrate_status(int32_t target, int32_t ack, int64_t elapsed_ms);

#ifdef __cplusplus
}
#endif
#endif
