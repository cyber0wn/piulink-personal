#ifndef PIULINK_ANDROID_VIDEO_FINAL_GATE_H
#define PIULINK_ANDROID_VIDEO_FINAL_GATE_H
#include <stdbool.h>
#include <stdint.h>
enum {
    PL_ANDROID_VIDEO_FINAL_WAIT_FOR_IDR = 1,
    PL_ANDROID_VIDEO_FINAL_REQUEST_IDR = 2,
    PL_ANDROID_VIDEO_FINAL_WAIT_FOR_RFI = 4,
    PL_ANDROID_VIDEO_FINAL_DISCARD_FRAME = 8,
    PL_ANDROID_VIDEO_FINAL_DROP_FRAME_STATE = 16,
    PL_ANDROID_VIDEO_FINAL_PRESERVE_IDR_STATE = 32,
};
uint32_t pl_android_video_final_gate(bool waiting_for_idr,
                                    bool waiting_for_rfi,
                                    bool waiting_for_next_success,
                                    bool drop_state_pending,
                                    bool nal_chain_present,
                                    bool idr_frame);
#endif
