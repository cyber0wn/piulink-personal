#ifndef PIULINK_CLIENT_VIDEO_RECONSTRUCT_H
#define PIULINK_CLIENT_VIDEO_RECONSTRUCT_H

#include <stdbool.h>
#include <stdint.h>

typedef struct PlClientVideoReconstructPlan {
    uint32_t needed_packets;
    int32_t action;
} PlClientVideoReconstructPlan;

enum {
    PL_CLIENT_VIDEO_RECONSTRUCT_WAIT = 0,
    PL_CLIENT_VIDEO_RECONSTRUCT_PREDICT_LOSS = 1,
    PL_CLIENT_VIDEO_RECONSTRUCT_COMPLETE_WITHOUT_FEC = 2,
    PL_CLIENT_VIDEO_RECONSTRUCT_FEC_UNSUPPORTED = 3,
    PL_CLIENT_VIDEO_RECONSTRUCT_RUN_FEC = 4,
};

#ifdef __cplusplus
extern "C" {
#endif

PlClientVideoReconstructPlan pl_client_video_reconstruct_plan(
    uint32_t data_packets,
    uint32_t parity_packets,
    uint32_t pending_packets,
    uint32_t missing_packets,
    bool reported_loss,
    bool reordered_data_seen,
    uint32_t fec_percentage,
    uint32_t received_data_packets,
    int32_t server_generation,
    bool validation);

#ifdef __cplusplus
}
#endif

#endif
