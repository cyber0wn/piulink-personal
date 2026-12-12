#ifndef PIULINK_CLIENT_HEADLESS_LAUNCH_H
#define PIULINK_CLIENT_HEADLESS_LAUNCH_H

#include <stdbool.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct PlHeadlessLaunch PlHeadlessLaunch;

enum {
    PL_HEADLESS_STREAM = 1,
    PL_HEADLESS_QUIT = 2,
    PL_HEADLESS_PAIR = 3,
    PL_HEADLESS_LIST = 4,
};

enum {
    PL_HEADLESS_HOST_PAIRED = 1,
    PL_HEADLESS_REQUEST_READY,
    PL_HEADLESS_APP_CONFLICT,
    PL_HEADLESS_CHANGE_APPROVED,
    PL_HEADLESS_CHANGE_DECLINED,
    PL_HEADLESS_QUIT_CONFIRMED,
    PL_HEADLESS_REQUEST_FAILED,
    PL_HEADLESS_STREAM_CONNECTED,
    PL_HEADLESS_STREAM_FAILED,
    PL_HEADLESS_STREAM_RELEASED,
};

enum {
    PL_HEADLESS_NO_ACTION = 0,
    PL_HEADLESS_READ_APPS,
    PL_HEADLESS_ASK_BEFORE_QUIT,
    PL_HEADLESS_STOP_APP,
    PL_HEADLESS_START_STREAM,
    PL_HEADLESS_EXIT_SUCCESS,
    PL_HEADLESS_EXIT_FAILURE,
    PL_HEADLESS_EXIT_CANCELED,
};

bool pl_client_headless_route(int32_t command, bool packaged_caller);
PlHeadlessLaunch* pl_client_headless_new(int32_t command);
int32_t pl_client_headless_event(PlHeadlessLaunch* state, int32_t event);
void pl_client_headless_free(PlHeadlessLaunch* state);
bool pl_client_headless_confirm(const uint16_t* question);
bool pl_client_headless_monitor_origin(int32_t* x, int32_t* y);

#ifdef __cplusplus
}
#endif
#endif
