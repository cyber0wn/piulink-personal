#pragma once
#include <stdbool.h>
#include <stdint.h>

#define PIULINK_SHADER_UNSUPPORTED UINT32_MAX
enum {
    PIULINK_COLORSPACE_REC_601 = 0,
    PIULINK_COLORSPACE_REC_709 = 1,
    PIULINK_COLORSPACE_REC_2020 = 2,
};
enum {
    PIULINK_DXGI_444_OTHER = 0,
    PIULINK_DXGI_444_AYUV = 1,
    PIULINK_DXGI_444_Y410 = 2,
};
enum {
    PIULINK_SHADER_GENERIC_YUV_420 = 0,
    PIULINK_SHADER_BT_601_LIMITED_YUV_420 = 1,
    PIULINK_SHADER_BT_2020_LIMITED_YUV_420 = 2,
    PIULINK_SHADER_GENERIC_AYUV = 3,
    PIULINK_SHADER_GENERIC_Y410 = 4,
};

typedef struct PiuLinkRenderColorInput {
    int32_t colorspace;
    uint8_t full_range;
    uint8_t yuv444;
    int32_t dxgi_444_format;
    uint8_t has_previous;
    int32_t previous_colorspace;
    uint8_t previous_full_range;
} PiuLinkRenderColorInput;

typedef struct PiuLinkRenderColorPlan {
    uint32_t shader_id;
    uint8_t update_constants;
    uint8_t matrix_valid;
    float csc_matrix[12];
    float offsets[3];
} PiuLinkRenderColorPlan;

#ifdef __cplusplus
extern "C" {
#endif
bool pl_client_render_color_plan(const PiuLinkRenderColorInput* input,
                                 PiuLinkRenderColorPlan* output);
#ifdef __cplusplus
}
#endif
