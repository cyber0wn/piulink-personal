#ifndef PIULINK_ANDROID_VIDEO_RECOVERY_H
#define PIULINK_ANDROID_VIDEO_RECOVERY_H
#include <stdbool.h>
#include <stdint.h>
enum {
    PL_ANDROID_VIDEO_WAIT_FOR_IDR = 1,
    PL_ANDROID_VIDEO_REQUEST_IDR = 2,
    PL_ANDROID_VIDEO_WAIT_FOR_RFI = 4,
};
uint32_t pl_android_video_drop_frame_policy(bool strict_idr_wait,
                                           bool idr_frame_processed,
                                           bool already_waiting_for_idr,
                                           uint32_t *consecutive_drops,
                                           uint32_t drop_limit);
#endif
