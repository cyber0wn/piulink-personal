#pragma once
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

uint8_t pl_block_readiness(uint32_t total, uint32_t needed, uint32_t pending,
                           uint32_t missing, bool reported, bool reordered);
int32_t pl_video_recover(uint8_t *const *shards, const uint8_t *marks,
                         uint32_t data, uint32_t parity, uint32_t bytes);
int32_t pl_audio_recover(uint8_t *const *shards, const uint8_t *marks, uint32_t bytes);

/* Cross-platform Client Identity & Host XML */
typedef struct {
    uint8_t pem[4096];
    uint8_t pkcs8[4096];
    size_t pem_len;
    size_t pkcs8_len;
} PlIdentityBytes;

bool pl_android_generate_client_identity(const char *not_before, const char *not_after,
                                         PlIdentityBytes *output);

/* Cross-platform P2P Direct Tunnel & Block-Delta Updater */
typedef struct PLMobileSession PLMobileSession;

PLMobileSession *pl_tunnel_start_json(const char *config_json, char **error_out);
PLMobileSession *pl_tunnel_start_invite(const char *invite, const uint8_t *cert_pem,
                                        size_t cert_len, const uint8_t *key_pem, size_t key_len,
                                        const uint8_t *pinned_der, size_t pinned_len,
                                        char **error_out);
int32_t pl_tunnel_alive(const PLMobileSession *session);
char *pl_tunnel_peer_address(const PLMobileSession *session);
int32_t pl_tunnel_file_transfer_port(const PLMobileSession *session);
char *pl_tunnel_stats_json(const PLMobileSession *session);
void pl_tunnel_stop(PLMobileSession *session);

char *pl_mobile_parse_access_invite(const char *invite, char **error_out);
char *pl_mobile_read_access_pin(const char *host, char **error_out);
int32_t pl_mobile_prepare_desktop(const char *host, const char *pin,
                                  const uint8_t *cert_pem, size_t cert_len,
                                  const uint8_t *key_pem, size_t key_len,
                                  const char *permit, const char *request_id, char **error_out);
char *pl_mobile_check_update(const char *channel, const char *installed, char **error_out);
char *pl_mobile_prepare_update(const char *channel, const char *installed,
                               const char *cache, const char *seed, char **error_out);
char *pl_mobile_prepare_confirmed_update(const char *channel, const char *installed,
                                         const char *cache, const char *seed, const char *version,
                                         const char *sha256, char **error_out);
void pl_tunnel_free_string(char *ptr);

/* Unified Cross-Platform Client Streaming Engine C ABI */
typedef struct {
    void *context;
    void (*stage_starting)(void *ctx, int32_t stage);
    void (*stage_complete)(void *ctx, int32_t stage);
    void (*stage_failed)(void *ctx, int32_t stage, int32_t error_code);
    void (*connection_started)(void *ctx);
    void (*connection_terminated)(void *ctx, int32_t error_code);
    void (*connection_status_update)(void *ctx, int32_t status);
    void (*rumble)(void *ctx, uint16_t controller, uint16_t low_freq, uint16_t high_freq);
    void (*rumble_triggers)(void *ctx, uint16_t controller, uint16_t left, uint16_t right);
    void (*set_motion_event_state)(void *ctx, uint16_t controller, uint8_t motion_type, uint16_t report_rate_hz);
    void (*set_controller_led)(void *ctx, uint16_t controller, uint8_t r, uint8_t g, uint8_t b);
    void (*set_hdr_mode)(void *ctx, bool enabled, const uint8_t *metadata_le, size_t metadata_len);
    int32_t (*dr_setup)(void *ctx, int32_t video_format, int32_t width, int32_t height, int32_t redraw_rate);
    void (*dr_start)(void *ctx);
    void (*dr_stop)(void *ctx);
    void (*dr_cleanup)(void *ctx);
    int32_t (*dr_submit_decode_unit)(void *ctx, const uint8_t *data, size_t len, int32_t unit_type,
                                     int32_t frame_number, int32_t frame_type,
                                     uint16_t host_latency_100us, int64_t receive_time_ms,
                                     int64_t enqueue_time_ms);
    int32_t (*ar_init)(void *ctx, int32_t audio_config, int32_t sample_rate, int32_t samples_per_frame);
    void (*ar_start)(void *ctx);
    void (*ar_stop)(void *ctx);
    void (*ar_cleanup)(void *ctx);
    void (*ar_play_sample)(void *ctx, const int16_t *pcm, size_t sample_count);
} PlClientCallbacks;

typedef struct {
    const char *address;
    const char *app_version;
    const char *rtsp_session_url;
    uint32_t server_codec_modes;
    int32_t width;
    int32_t height;
    int32_t fps;
    int32_t bitrate_kbps;
    int32_t packet_size;
    int32_t streaming_remotely;
    int32_t audio_configuration;
    uint32_t supported_video_formats;
    int32_t client_refresh_rate_x100;
    uint8_t ri_aes_key[16];
    uint32_t ri_key_id;
    int32_t video_capabilities;
    int32_t color_space;
    int32_t color_range;
} PlClientStartConfig;

/* Apple direct-LAN eligibility. Call verified_lan_route only after the
 * caller has authenticated the host and launch response through pinned HTTPS.
 * These functions do not perform network I/O or authenticate the caller. */
bool pl_client_engine_direct_lan_route(const char *address, uint16_t http_port, uint16_t https_port);
bool pl_client_engine_verified_lan_route(const char *address, uint16_t http_port, uint16_t https_port,
                                        const char *rtsp_session_url);

/* Register a copied callback table while idle. Serialize registration, start,
 * and stop. Keep context valid until stop returns. Interrupt may be called
 * from another thread while start is pending. */
bool pl_client_engine_register_callbacks(const PlClientCallbacks *callbacks);
int32_t pl_client_engine_start(const PlClientStartConfig *cfg);
// -1 keeps the fixed rate; 0 balances, 1 favors quality, and 2 favors stability.
// Enable automatic tuning only after selecting a verified LAN route.
int32_t pl_client_engine_start_with_bitrate(const PlClientStartConfig *cfg, int32_t tuning);
void pl_client_engine_stop(void);
void pl_client_engine_interrupt(void);
void pl_client_engine_request_idr(void);
int32_t pl_client_engine_send_piulink_control(int32_t op, int32_t value);
int32_t pl_client_engine_get_piulink_ack(int32_t op);
int64_t pl_client_engine_estimated_rtt(void);
void pl_client_engine_send_mouse_move(int16_t dx, int16_t dy);
void pl_client_engine_send_mouse_position(int16_t x, int16_t y, int16_t ref_w, int16_t ref_h);
void pl_client_engine_send_mouse_button(uint8_t event, uint8_t button);
void pl_client_engine_send_keyboard(int16_t code, uint8_t action, uint8_t modifiers, uint8_t flags);
void pl_client_engine_send_scroll(int16_t clicks);
void pl_client_engine_send_hscroll(int16_t clicks);
void pl_client_engine_send_utf8(const uint8_t *text, size_t len);
uint32_t pl_client_engine_host_feature_flags(void);
int32_t pl_client_engine_send_touch(uint8_t event, uint32_t pointer, float x, float y,
                                   float pressure, float major, float minor, uint16_t rotation);
int32_t pl_client_engine_send_pen(uint8_t event, uint8_t tool, uint8_t buttons, float x, float y,
                                 float pressure, float major, float minor, uint16_t rotation, uint8_t tilt);
int32_t pl_client_engine_send_controller_arrival(uint8_t slot, uint16_t active_mask, uint8_t controller_type,
                                                uint32_t buttons, uint16_t capabilities);
int32_t pl_client_engine_send_controller_battery(uint8_t slot, uint8_t battery_state, uint8_t battery_percentage);
int32_t pl_client_engine_send_controller_motion(uint8_t slot, uint8_t motion_type, float x, float y, float z);
int32_t pl_client_engine_send_controller_touch(uint8_t slot, uint8_t event, uint32_t pointer,
                                              float x, float y, float pressure);
void pl_client_engine_send_multi_controller(int16_t slot, int16_t active_mask, int32_t buttons,
                                            uint8_t lt, uint8_t rt, int16_t lx, int16_t ly,
                                            int16_t rx, int16_t ry);

#ifdef __cplusplus
}
#endif
