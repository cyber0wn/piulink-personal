#ifndef PIULINK_ANDROID_VIDEO_HEADER_STATE_H
#define PIULINK_ANDROID_VIDEO_HEADER_STATE_H
#include <stdbool.h>
#include <stdint.h>
enum {
    PL_ANDROID_VIDEO_CLEAR_IDR_WAIT = 1,
    PL_ANDROID_VIDEO_CLEAR_RFI_WAIT = 2,
    PL_ANDROID_VIDEO_CLEAR_NEXT_SUCCESS_WAIT = 4,
    PL_ANDROID_VIDEO_SET_FRAME_IDR = 8,
    PL_ANDROID_VIDEO_RFI_SATISFIED = 16,
    PL_ANDROID_VIDEO_RECOGNIZED_KIND = 32,
};
uint32_t pl_android_video_header_state(uint32_t kind, bool bitstream_codec,
                                       bool waiting_rfi);
#endif
