#ifndef PIULINK_ANDROID_VIDEO_RECONSTRUCT_H
#define PIULINK_ANDROID_VIDEO_RECONSTRUCT_H
#include <stdbool.h>
#include <stdint.h>
enum {
    PL_ANDROID_VIDEO_WAIT = 0,
    PL_ANDROID_VIDEO_PREDICT_LOSS = 1,
    PL_ANDROID_VIDEO_COMPLETE_WITHOUT_FEC = 2,
    PL_ANDROID_VIDEO_FEC_UNSUPPORTED = 3,
    PL_ANDROID_VIDEO_RUN_FEC = 4,
};
int32_t pl_android_video_reconstruct_policy(uint32_t data_packets,
                                             uint32_t parity_packets,
                                             uint32_t pending_packets,
                                             uint32_t missing_packets,
                                             bool reported_loss,
                                             bool reordered_data_seen,
                                             uint32_t fec_percentage,
                                             uint32_t received_data_packets,
                                             uint32_t server_generation,
                                             bool validation);
#endif
