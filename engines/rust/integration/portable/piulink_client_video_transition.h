#ifndef PIULINK_CLIENT_VIDEO_TRANSITION_H
#define PIULINK_CLIENT_VIDEO_TRANSITION_H

#include <stdbool.h>
#include <stdint.h>

enum {
    PL_CLIENT_VIDEO_REJECT_OLD_BLOCK = 0,
    PL_CLIENT_VIDEO_CONTINUE_BLOCK = 1,
    PL_CLIENT_VIDEO_START_BLOCK = 2,
    PL_CLIENT_VIDEO_SKIP_MISSED_MULTI_BLOCK = 3,
    PL_CLIENT_VIDEO_SKIP_MISSING_BLOCKS = 4,
};

#ifdef __cplusplus
extern "C" {
#endif

int32_t pl_client_video_transition(uint32_t current_frame,
                                   uint32_t incoming_frame,
                                   uint8_t current_block,
                                   uint8_t incoming_block,
                                   uint32_t pending_packets,
                                   uint8_t last_block);
bool pl_client_video_should_report_gap(uint32_t current_frame,
                                      uint32_t incoming_frame,
                                      bool already_reported);

#ifdef __cplusplus
}
#endif

#endif
