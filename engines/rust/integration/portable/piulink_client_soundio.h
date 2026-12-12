#pragma once

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

struct SoundIoChannelArea;

typedef struct {
    const uint8_t* data;
    const int32_t* sources;
    int32_t filled_frames;
    int32_t min_frames;
    int32_t max_frames;
    int32_t source_channels;
    int32_t output_channels;
    int32_t sample_bytes;
    int32_t rate;
    double packet_duration;
} PiuLinkSoundIoBuffer;

typedef struct {
    bool (*begin)(void*, struct SoundIoChannelArea**, int32_t*);
    bool (*end)(void*);
} PiuLinkSoundIoOps;

int32_t pl_client_soundio_score(const int32_t* layout, size_t count, int32_t channels);
int32_t pl_client_soundio_source_channel(int32_t id, int32_t channels);
double pl_client_soundio_duration(int32_t rate, int32_t samples);
int32_t pl_client_soundio_buffer_packets(double duration, bool wasapi);
int32_t pl_client_soundio_buffer_bytes(int32_t wanted, int32_t free_bytes, int32_t frame);
int32_t pl_client_soundio_write(const PiuLinkSoundIoBuffer* buffer, const PiuLinkSoundIoOps* ops, void* stream);

#ifdef __cplusplus
}
#endif
