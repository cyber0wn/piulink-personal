#ifndef PIULINK_CLIENT_VIDEO_LOSS_H
#define PIULINK_CLIENT_VIDEO_LOSS_H

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

void pl_client_video_loss_reset(void);
int32_t pl_client_video_loss_seen(uint64_t now_ms, uint32_t previous, uint32_t frame);
void pl_client_video_loss_delivered(void);
void pl_client_video_loss_complete(uint32_t frame);
// Loss in basis points. UINT32_MAX means no frame was finalized.
uint32_t pl_client_video_loss_take(void);

#ifdef __cplusplus
}
#endif
#endif
