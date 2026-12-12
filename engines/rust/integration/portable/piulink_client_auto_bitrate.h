#ifndef PIULINK_CLIENT_AUTO_BITRATE_H
#define PIULINK_CLIENT_AUTO_BITRATE_H

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct PlClientAutoBitrate PlClientAutoBitrate;
typedef struct PlClientThroughputHistory PlClientThroughputHistory;

PlClientThroughputHistory *pl_client_throughput_new(void);
void pl_client_throughput_free(PlClientThroughputHistory *state);
uint32_t pl_client_throughput_observe(PlClientThroughputHistory *state,
                                      uint64_t nowMs, uint32_t receivedKbps);

// route: 0 unknown/remote, 1 LAN, 2 managed overlay.
// preference: 0 balanced, 1 stable, 2 quality.
uint32_t pl_client_auto_bitrate_startup(uint32_t width, uint32_t height,
                                        uint32_t fps, uint32_t route,
                                        uint32_t preference, uint32_t capKbps);
PlClientAutoBitrate *pl_client_auto_bitrate_new(uint32_t initialBudgetKbps,
                                                uint32_t ceilingKbps,
                                                uint32_t fps);
PlClientAutoBitrate *pl_client_auto_bitrate_new_with_options(uint32_t initialBudgetKbps,
                                                             uint32_t ceilingKbps,
                                                             uint32_t fps,
                                                             uint32_t options);
void pl_client_auto_bitrate_free(PlClientAutoBitrate *state);
void pl_client_auto_bitrate_set_fps(PlClientAutoBitrate *state, uint32_t fps);
uint32_t pl_client_auto_bitrate_observe(PlClientAutoBitrate *state,
                                        uint64_t nowMs,
                                        uint32_t acknowledgedKbps,
                                        uint32_t receivedKbps,
                                        float receivedFps,
                                        float renderedFps,
                                        float networkLossPercent,
                                        float jitterLossPercent,
                                        float decodeMs,
                                        float renderMs,
                                        uint32_t rttMs);

#ifdef __cplusplus
}
#endif
#endif
