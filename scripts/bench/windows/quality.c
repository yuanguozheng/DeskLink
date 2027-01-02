// SPDX-License-Identifier: GPL-3.0-or-later
// Feed the same 3840x2160 NV12 sequence to each 4K x264 configuration.
// Write Annex B to stdout for independent decoding and comparison.
#include <errno.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <x264.h>
#include "../../../host/portable/frame_clock.h"
#ifdef _WIN32
#include <fcntl.h>
#include <io.h>
#endif

int main(int argc, char **argv) {
    enum { W = 3840, H = 2160, BYTES = W * H * 3 / 2 };
    char *end = NULL;
    errno = 0;
    long rate = argc >= 2 ? strtol(argv[1], &end, 10) : 0;
    int threads = 12, sub = 0;
    for (int i = 2; i < argc; i++) {
        if (!strcmp(argv[i], "--16-threads") && threads == 12)
            threads = 16;
        else if (!strcmp(argv[i], "--psub16") && !sub)
            sub = 1;
        else
            rate = 0;
    }
    if (errno || !end || *end || rate < 8 || rate > 240) {
        fprintf(stderr, "usage: quality 8..240 [--16-threads] [--psub16] < 4k.nv12 > stream.h264\n");
        return 2;
    }
#ifdef _WIN32
    if (_setmode(_fileno(stdin), _O_BINARY) == -1 || _setmode(_fileno(stdout), _O_BINARY) == -1)
        return 1;
#endif
    x264_param_t params;
    if (x264_param_default_preset(&params, "ultrafast", "zerolatency") < 0)
        return 1;
    params.i_csp = X264_CSP_NV12;
    params.i_width = W;
    params.i_height = H;
    params.i_fps_num = 60;
    params.i_fps_den = 1;
    params.i_threads = threads;
    if (sub)
        params.analyse.inter = X264_ANALYSE_PSUB16x16;
    params.i_keyint_max = 300;
    params.b_repeat_headers = params.b_annexb = params.b_aud = 1;
    params.vui.i_colmatrix = 1;
    params.rc.i_rc_method = X264_RC_ABR;
    params.rc.i_bitrate = params.rc.i_vbv_max_bitrate = (int)rate * 1000;
    params.rc.i_vbv_buffer_size = cpu_vbv_kbit((unsigned)rate, 1);
    x264_t *encoder = x264_encoder_open(&params);
    if (!encoder)
        return 1;
    int status = 1;
    uint8_t *pixels = malloc(BYTES);
    if (!pixels)
        goto done;
    x264_picture_t in, out;
    x264_picture_init(&in);
    in.img.i_csp = X264_CSP_NV12;
    in.img.i_plane = 2;
    in.img.i_stride[0] = in.img.i_stride[1] = W;
    in.img.plane[0] = pixels;
    in.img.plane[1] = pixels + W * H;
    for (int64_t i = 0;; ++i) {
        size_t n = fread(pixels, 1, BYTES, stdin);
        if (n == 0 && feof(stdin) && !ferror(stdin) && i > 0) {
            status = fflush(stdout) || ferror(stdout);
            break;
        }
        if (n != BYTES) {
            fprintf(stderr, "missing or incomplete NV12 frame at %lld\n", (long long)i);
            break;
        }
        in.i_pts = i;
        in.i_type = i ? X264_TYPE_AUTO : X264_TYPE_IDR;
        x264_nal_t *nal;
        int count;
        int bytes = x264_encoder_encode(encoder, &nal, &count, &in, &out);
        if (bytes <= 0 || out.i_pts != i)
            break;
        for (int j = 0; j < count; j++) {
            size_t length = nal[j].i_payload;
            if (fwrite(nal[j].p_payload, 1, length, stdout) != length)
                goto done;
        }
    }
done:
    free(pixels);
    x264_encoder_close(encoder);
    return status;
}
