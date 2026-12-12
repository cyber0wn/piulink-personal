#ifndef PIULINK_ANDROID_CONTROL_ROUTE_H
#define PIULINK_ANDROID_CONTROL_ROUTE_H

#include <stdbool.h>
#include <stdint.h>

enum {
    PL_CONTROL_ROUTE_ACK = 1,
    PL_CONTROL_ROUTE_HDR = 2,
    PL_CONTROL_ROUTE_ASYNC = 4,
    PL_CONTROL_ROUTE_TERMINATION = 8,
};

typedef struct {
    uint32_t flags;
    int32_t feedback_kind;
} PlAndroidControlRoute;

bool pl_android_control_route(uint16_t packet_type, const uint16_t *feedback_types,
                              uint16_t termination_type, uint16_t ack_type,
                              PlAndroidControlRoute *out);

#endif
