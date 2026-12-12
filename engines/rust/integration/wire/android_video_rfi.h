#ifndef PIULINK_ANDROID_VIDEO_RFI_H
#define PIULINK_ANDROID_VIDEO_RFI_H
#include <stdbool.h>
#include <stdint.h>
enum {
    PL_ANDROID_VIDEO_RFI_NO_CHANGE = 0,
    PL_ANDROID_VIDEO_RFI_LEFT_SPECULATIVE = 1,
    PL_ANDROID_VIDEO_RFI_ENTERED_SPECULATIVE = 2,
};
int32_t pl_android_video_rfi_packet(bool *received_oos, uint32_t *last_oos_timestamp,
                                    uint32_t presentation_timestamp, bool out_of_sequence,
                                    bool fec_recovery);
bool pl_android_video_rfi_correct_prediction(bool reported_loss, bool *received_oos,
                                             uint32_t *last_oos_timestamp,
                                             uint32_t frame_timestamp);
#endif
