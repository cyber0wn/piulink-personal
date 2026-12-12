#ifndef PIULINK_ANDROID_AUDIO_DECODE_H
#define PIULINK_ANDROID_AUDIO_DECODE_H
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
typedef struct {
    void (*sample)(void *, const uint8_t *, size_t, bool, bool);
    void (*gap)(void *, uint16_t, uint16_t);
    void (*decrypt_failed)(void *, uint16_t);
} PlAudioDecodeOps;
int32_t pl_audio_decode_input(uint16_t *last_sequence, const uint8_t *packet, size_t length,
                              bool encrypted, const uint8_t *key, size_t key_length,
                              uint32_t key_id, void *context, const PlAudioDecodeOps *ops);
#endif
