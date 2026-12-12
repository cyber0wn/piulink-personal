#ifndef PIULINK_AV1_ENCODER_H
#define PIULINK_AV1_ENCODER_H

#include <stdbool.h>
#include <stdint.h>

typedef struct PiuAv1Encoder PiuAv1Encoder;

PiuAv1Encoder *piu_av1_open(int width, int height, int fps, int bitrate);
bool piu_av1_submit(PiuAv1Encoder *encoder, const uint8_t *y, int y_stride,
                    const uint8_t *uv, int uv_stride, bool keyframe);
bool piu_av1_flush(PiuAv1Encoder *encoder);
// Returns -1 on error, 0 when empty, 1 for a packet, and 2 at end of stream.
// Packet bytes are owned by the encoder until the next call to receive.
int piu_av1_receive(PiuAv1Encoder *encoder, const uint8_t **bytes, uint32_t *size);
void piu_av1_close(PiuAv1Encoder *encoder);

#endif
