#ifndef PIULINK_CLIENT_STREAM_BAR_H
#define PIULINK_CLIENT_STREAM_BAR_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

enum {
    PL_STREAM_BAR_NONE = 0,
    PL_STREAM_BAR_MENU = 1,
    PL_STREAM_BAR_DISCONNECT = 2,
    PL_STREAM_MENU_FULLSCREEN = 1,
    PL_STREAM_MENU_STATISTICS = 2,
    PL_STREAM_MENU_MUTE = 3,
    PL_STREAM_MENU_MINIMIZE = 4,
    PL_STREAM_MENU_CURSOR = 5,
    PL_STREAM_MENU_DISPLAY_MODE = 6,
    PL_STREAM_MENU_BITRATE = 7,
    PL_STREAM_MENU_DISCONNECT = 8,
    PL_STREAM_MENU_MICROPHONE = 9,
    PL_STREAM_MENU_COMPACT = 10,
};

enum {
    PL_STREAM_DISPLAY_IDLE = 0,
    PL_STREAM_DISPLAY_PENDING = 1,
    PL_STREAM_DISPLAY_APPLIED = 2,
    PL_STREAM_DISPLAY_FAILED = 3,
};

enum {
    PL_STREAM_MIC_OFF = 0,
    PL_STREAM_MIC_STARTING = 1,
    PL_STREAM_MIC_ON = 2,
    PL_STREAM_MIC_STOPPING = 3,
    PL_STREAM_MIC_FAILED = 4,
};

typedef struct {
    int32_t ceiling_kbps;
    int32_t requested_kbps;
    int32_t applied_kbps;
    bool can_restore_auto;
    bool auto_active;
} PlStreamBitrateState;

typedef struct {
    bool chinese;
    bool fullscreen;
    bool stats;
    bool muted;
    bool local_cursor;
    bool local_cursor_available;
    bool compact;
    bool live_display;
    bool disconnect_requested;
    int32_t mic_state;
} PlStreamControlState;

typedef struct {
    bool chinese;
    bool fullscreen;
    bool stats;
    bool muted;
    bool local_cursor_available;
    bool live_display;
    int32_t ceiling_kbps;
    int32_t requested_kbps;
    int32_t applied_kbps;
    bool can_restore_auto;
    bool auto_active;
} PlStreamMenuState;

typedef struct {
    int32_t kind;
    int32_t value;
} PlStreamMenuAction;

typedef bool (*PlStreamMenuTick)(void* context);

int32_t pl_client_stream_bar_width(void);
int32_t pl_client_stream_bar_height(void);
int32_t pl_client_stream_bar_hit(int32_t window_width, int32_t x, int32_t y);
bool pl_client_stream_bar_draw(uint32_t* pixels, size_t pixel_count, bool chinese);
PlStreamMenuAction pl_client_stream_menu_show(void* window, const PlStreamMenuState* state,
                                              PlStreamMenuTick tick, void* context);
void pl_client_stream_display_reset(void);
bool pl_client_stream_display_menu_update(const uint8_t* data, size_t len);
void pl_client_stream_display_queue(int32_t value);
int32_t pl_client_stream_display_take(void);
bool pl_client_stream_display_finish(bool applied);
int32_t pl_client_stream_display_status(void);
size_t pl_client_stream_display_item_count(void);
bool pl_client_stream_display_item_get(size_t index, int32_t* token_out, bool* desktop_out,
                                       bool* current_out, char* title_buf, size_t title_buf_len);

PlStreamMenuAction pl_client_stream_menu_action_from_id(size_t item_id);

size_t pl_client_stream_bitrate_presets(int32_t* out_kbps, size_t max_count);
void pl_client_stream_bitrate_reset(int32_t ceiling_kbps, bool can_restore_auto,
                                    bool auto_active, int32_t applied_kbps);
void pl_client_stream_bitrate_set_ceiling(int32_t ceiling_kbps, bool can_restore_auto);
bool pl_client_stream_bitrate_request(int32_t kbps);
bool pl_client_stream_bitrate_confirm(int32_t applied_kbps, bool auto_active, bool ok);
bool pl_client_stream_bitrate_state(PlStreamBitrateState* out);

void pl_client_stream_controls_reset(void);
bool pl_client_stream_controls_get(PlStreamControlState* out);
void pl_client_stream_controls_set(const PlStreamControlState* state);
void pl_client_stream_controls_set_mic(int32_t mic_state, const char* detail_utf8);
size_t pl_client_stream_controls_get_mic_detail(char* buf, size_t buf_len);
void pl_client_stream_controls_request_disconnect(void);

#ifdef __cplusplus
}
#endif

#endif
