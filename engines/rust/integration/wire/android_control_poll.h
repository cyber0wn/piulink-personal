#ifndef PIULINK_ANDROID_CONTROL_POLL_H
#define PIULINK_ANDROID_CONTROL_POLL_H
#include <stdbool.h>
#include <stdint.h>
enum {
    PL_CONTROL_WAIT_FOR_READABLE = 0,
    PL_CONTROL_DRAIN_PENDING_RECEIVES = 1,
    PL_CONTROL_WAIT_FOR_DISCONNECT = 2,
    PL_CONTROL_PROCESS_SERVICE_RESULT = 0,
    PL_CONTROL_REMOVE_DISCONNECT_INTERCEPT = 1,
    PL_CONTROL_TERMINATE_ON_TIMEOUT = 2
};
int32_t pl_control_poll_plan(bool disconnect_pending, bool has_intercept);
uint32_t pl_control_poll_timeout(int32_t plan);
int32_t pl_control_timeout_result(int32_t plan, int32_t result);
uint32_t pl_enet_wait(uint32_t next, uint32_t now, uint32_t ping);
#endif
