#pragma once

#include <stdbool.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

enum {
    PL_TERMINATION_GRACEFUL = 0,
    PL_TERMINATION_NO_VIDEO_TRAFFIC = 1,
    PL_TERMINATION_NO_VIDEO_FRAME = 2,
    PL_TERMINATION_HOST_STARTUP = 3,
    PL_TERMINATION_FRAME_CONVERSION = 4,
    PL_TERMINATION_OTHER_DECIMAL = 5,
    PL_TERMINATION_OTHER_HEX = 6,
};

void pl_client_termination_arm(void (*callback)(int32_t));
bool pl_client_termination_signal(int32_t reason);
bool pl_client_termination_interrupted(void);
void pl_client_termination_interrupt(void);
void pl_client_termination_drain(void);
void pl_client_termination_streaming(void);
bool pl_client_termination_can_quit_app(void);
uint8_t pl_client_termination_classify(int32_t reason);

#ifdef __cplusplus
}
#endif
