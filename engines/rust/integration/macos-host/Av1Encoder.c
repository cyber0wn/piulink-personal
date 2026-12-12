#include "Av1Encoder.h"
#include <EbSvtAv1Enc.h>
#include <stdlib.h>
#include <string.h>

struct PiuAv1Encoder {
    EbComponentType *codec;
    EbBufferHeaderType *packet;
    EbSvtIOFormat image;
    uint8_t *planes;
    int width;
    int height;
    int64_t pts;
    bool initialized;
    bool flushing;
    bool ended;
};

PiuAv1Encoder *piu_av1_open(int width, int height, int fps, int bitrate)
{
    if (width < 64 || width > 3840 || height < 64 || height > 2160 ||
        width % 2 || height % 2 || fps < 1 || fps > 120 || bitrate <= 0) {
        return NULL;
    }

    PiuAv1Encoder *encoder = calloc(1, sizeof(*encoder));
    if (!encoder) {
        return NULL;
    }

    size_t pixels = (size_t)width * height;
    encoder->planes = malloc(pixels + pixels / 2);
    EbSvtAv1EncConfiguration config;
    if (!encoder->planes || svt_av1_enc_init_handle(&encoder->codec, &config) != EB_ErrorNone) {
        piu_av1_close(encoder);
        return NULL;
    }

    encoder->width = width;
    encoder->height = height;
    encoder->image = (EbSvtIOFormat){
        .luma = encoder->planes,
        .cb = encoder->planes + pixels,
        .cr = encoder->planes + pixels + pixels / 4,
        .y_stride = width,
        .cb_stride = width / 2,
        .cr_stride = width / 2,
    };

    config.source_width = width;
    config.source_height = height;
    config.frame_rate_numerator = fps;
    config.frame_rate_denominator = 1;
    config.encoder_bit_depth = 8;
    config.encoder_color_format = EB_YUV420;
    config.profile = MAIN_PROFILE;
    config.enc_mode = 11;
    config.pred_structure = 1; // SVT-AV1 low-delay prediction.
    config.look_ahead_distance = 0;
    config.rtc = true;
    config.rate_control_mode = SVT_AV1_RC_MODE_CBR;
    config.target_bit_rate = bitrate;
    config.intra_period_length = fps * 2 - 1;
    config.intra_refresh_type = SVT_AV1_KF_REFRESH;
    config.color_primaries = EB_CICP_CP_BT_709;
    config.transfer_characteristics = EB_CICP_TC_BT_709;
    config.matrix_coefficients = EB_CICP_MC_BT_709;
    config.color_range = EB_CR_STUDIO_RANGE;

    if (svt_av1_enc_set_parameter(encoder->codec, &config) != EB_ErrorNone ||
        svt_av1_enc_init(encoder->codec) != EB_ErrorNone) {
        piu_av1_close(encoder);
        return NULL;
    }
    encoder->initialized = true;
    return encoder;
}

bool piu_av1_submit(PiuAv1Encoder *encoder, const uint8_t *y, int y_stride,
                    const uint8_t *uv, int uv_stride, bool keyframe)
{
    int width = encoder->width;
    int height = encoder->height;
    if (encoder->flushing || y_stride < width || uv_stride < width) {
        return false;
    }
    for (int row = 0; row < height; row++) {
        memcpy(encoder->image.luma + row * width, y + (size_t)row * y_stride, width);
    }
    for (int row = 0; row < height / 2; row++) {
        const uint8_t *source = uv + (size_t)row * uv_stride;
        uint8_t *cb = encoder->image.cb + row * (width / 2);
        uint8_t *cr = encoder->image.cr + row * (width / 2);
        for (int col = 0; col < width / 2; col++) {
            cb[col] = source[col * 2];
            cr[col] = source[col * 2 + 1];
        }
    }

    EbBufferHeaderType input = {
        .size = sizeof(input),
        .p_buffer = (uint8_t *)&encoder->image,
        .n_filled_len = (uint32_t)(width * height * 3 / 2),
        .pts = encoder->pts++,
        .pic_type = keyframe ? EB_AV1_KEY_PICTURE : EB_AV1_INVALID_PICTURE,
    };
    return svt_av1_enc_send_picture(encoder->codec, &input) == EB_ErrorNone;
}

bool piu_av1_flush(PiuAv1Encoder *encoder)
{
    if (encoder->flushing) {
        return true;
    }
    EbBufferHeaderType eos = {.size = sizeof(eos), .flags = EB_BUFFERFLAG_EOS};
    encoder->flushing = svt_av1_enc_send_picture(encoder->codec, &eos) == EB_ErrorNone;
    return encoder->flushing;
}

int piu_av1_receive(PiuAv1Encoder *encoder, const uint8_t **bytes, uint32_t *size)
{
    if (encoder->packet) {
        svt_av1_enc_release_out_buffer(&encoder->packet);
    }
    if (encoder->ended) {
        return 2;
    }
    EbErrorType status = svt_av1_enc_get_packet(encoder->codec, &encoder->packet, encoder->flushing);
    if (status == EB_NoErrorEmptyQueue) {
        return 0;
    }
    if (status != EB_ErrorNone || !encoder->packet) {
        return -1;
    }
    encoder->ended = (encoder->packet->flags & EB_BUFFERFLAG_EOS) != 0;
    *bytes = encoder->packet->p_buffer;
    *size = encoder->packet->n_filled_len;
    return *size ? 1 : (encoder->ended ? 2 : -1);
}

void piu_av1_close(PiuAv1Encoder *encoder)
{
    if (!encoder) {
        return;
    }
    if (encoder->packet) {
        svt_av1_enc_release_out_buffer(&encoder->packet);
    }
    if (encoder->initialized) {
        svt_av1_enc_deinit(encoder->codec);
    }
    if (encoder->codec) {
        svt_av1_enc_deinit_handle(encoder->codec);
    }
    free(encoder->planes);
    free(encoder);
}
