/* Minimal 8-bit libjpeg-turbo decode adapter with ARMv7 NEON SIMD dispatch.
 *
 * Streams 16 scanlines at a time through an L1/L2-cache-hot strip buffer into
 * the caller's GrayImage buffer, avoiding a full-resolution RGB8 allocation
 * while preserving exact reader (BT.709) and cover luma formulas.
 */

#include <setjmp.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>

#define JPEG_INTERNALS
#include "jinclude.h"
#include "jpeglib.h"
#include "jerror.h"

#ifdef KINDLE_LJT_NEON
#include "jdct.h"
#include "jsimd.h"
#include "jsimddct.h"
#include "simd/jsimd.h"

extern void kindle_neon_rgb8_luma_rec709(uint8_t *restrict out, const uint8_t *restrict src, size_t count);
extern void kindle_neon_rgb8_luma_exact(uint8_t *restrict out, const uint8_t *restrict src, size_t count);

/* Runtime NEON check is performed by the Rust caller via AT_HWCAP (HWCAP_NEON)
 * before invoking kindle_turbo_jpeg_decode_gray on ARMv7 Linux. */
GLOBAL(int) jsimd_can_ycc_rgb(void) {
    return BITS_IN_JSAMPLE == 8 && sizeof(JDIMENSION) == 4 && RGB_PIXELSIZE == 3;
}
GLOBAL(int) jsimd_can_ycc_rgb565(void) { return 0; }
GLOBAL(void) jsimd_ycc_rgb_convert(j_decompress_ptr cinfo, JSAMPIMAGE input_buf,
                                   JDIMENSION input_row, JSAMPARRAY output_buf, int num_rows) {
    jsimd_ycc_extrgb_convert_neon(cinfo->output_width, input_buf, input_row, output_buf, num_rows);
}
GLOBAL(void) jsimd_ycc_rgb565_convert(j_decompress_ptr cinfo, JSAMPIMAGE input_buf,
                                      JDIMENSION input_row, JSAMPARRAY output_buf, int num_rows) {
    (void)cinfo; (void)input_buf; (void)input_row; (void)output_buf; (void)num_rows;
}
GLOBAL(int) jsimd_can_h2v2_upsample(void) {
    return BITS_IN_JSAMPLE == 8 && sizeof(JDIMENSION) == 4;
}
GLOBAL(int) jsimd_can_h2v1_upsample(void) {
    return BITS_IN_JSAMPLE == 8 && sizeof(JDIMENSION) == 4;
}
GLOBAL(void) jsimd_h2v2_upsample(j_decompress_ptr cinfo, jpeg_component_info *compptr,
                                 JSAMPARRAY input_data, JSAMPARRAY *output_data_ptr) {
    (void)compptr;
    jsimd_h2v2_upsample_neon(cinfo->max_v_samp_factor, cinfo->output_width,
                             input_data, output_data_ptr);
}
GLOBAL(void) jsimd_h2v1_upsample(j_decompress_ptr cinfo, jpeg_component_info *compptr,
                                 JSAMPARRAY input_data, JSAMPARRAY *output_data_ptr) {
    (void)compptr;
    jsimd_h2v1_upsample_neon(cinfo->max_v_samp_factor, cinfo->output_width,
                             input_data, output_data_ptr);
}
GLOBAL(int) jsimd_can_h2v2_fancy_upsample(void) {
    return BITS_IN_JSAMPLE == 8 && sizeof(JDIMENSION) == 4;
}
GLOBAL(int) jsimd_can_h2v1_fancy_upsample(void) {
    return BITS_IN_JSAMPLE == 8 && sizeof(JDIMENSION) == 4;
}
GLOBAL(int) jsimd_can_h1v2_fancy_upsample(void) {
    return BITS_IN_JSAMPLE == 8 && sizeof(JDIMENSION) == 4;
}
GLOBAL(void) jsimd_h2v2_fancy_upsample(j_decompress_ptr cinfo, jpeg_component_info *compptr,
                                       JSAMPARRAY input_data, JSAMPARRAY *output_data_ptr) {
    jsimd_h2v2_fancy_upsample_neon(cinfo->max_v_samp_factor, compptr->downsampled_width,
                                   input_data, output_data_ptr);
}
GLOBAL(void) jsimd_h2v1_fancy_upsample(j_decompress_ptr cinfo, jpeg_component_info *compptr,
                                       JSAMPARRAY input_data, JSAMPARRAY *output_data_ptr) {
    jsimd_h2v1_fancy_upsample_neon(cinfo->max_v_samp_factor, compptr->downsampled_width,
                                   input_data, output_data_ptr);
}
GLOBAL(void) jsimd_h1v2_fancy_upsample(j_decompress_ptr cinfo, jpeg_component_info *compptr,
                                       JSAMPARRAY input_data, JSAMPARRAY *output_data_ptr) {
    jsimd_h1v2_fancy_upsample_neon(cinfo->max_v_samp_factor, compptr->downsampled_width,
                                   input_data, output_data_ptr);
}
GLOBAL(int) jsimd_can_h2v2_merged_upsample(void) {
    return BITS_IN_JSAMPLE == 8 && sizeof(JDIMENSION) == 4 && RGB_PIXELSIZE == 3;
}
GLOBAL(int) jsimd_can_h2v1_merged_upsample(void) {
    return BITS_IN_JSAMPLE == 8 && sizeof(JDIMENSION) == 4 && RGB_PIXELSIZE == 3;
}
GLOBAL(void) jsimd_h2v2_merged_upsample(j_decompress_ptr cinfo, JSAMPIMAGE input_buf,
                                        JDIMENSION in_row_group_ctr, JSAMPARRAY output_buf) {
    jsimd_h2v2_extrgb_merged_upsample_neon(cinfo->output_width, input_buf,
                                           in_row_group_ctr, output_buf);
}
GLOBAL(void) jsimd_h2v1_merged_upsample(j_decompress_ptr cinfo, JSAMPIMAGE input_buf,
                                        JDIMENSION in_row_group_ctr, JSAMPARRAY output_buf) {
    jsimd_h2v1_extrgb_merged_upsample_neon(cinfo->output_width, input_buf,
                                           in_row_group_ctr, output_buf);
}
GLOBAL(int) jsimd_can_idct_2x2(void) {
    return DCTSIZE == 8 && sizeof(JCOEF) == 2 && BITS_IN_JSAMPLE == 8 &&
           sizeof(JDIMENSION) == 4 && sizeof(ISLOW_MULT_TYPE) == 2;
}
GLOBAL(int) jsimd_can_idct_4x4(void) {
    return DCTSIZE == 8 && sizeof(JCOEF) == 2 && BITS_IN_JSAMPLE == 8 &&
           sizeof(JDIMENSION) == 4 && sizeof(ISLOW_MULT_TYPE) == 2;
}
GLOBAL(int) jsimd_can_idct_islow(void) {
    return DCTSIZE == 8 && sizeof(JCOEF) == 2 && BITS_IN_JSAMPLE == 8 &&
           sizeof(JDIMENSION) == 4 && sizeof(ISLOW_MULT_TYPE) == 2;
}
GLOBAL(int) jsimd_can_idct_ifast(void) {
    return DCTSIZE == 8 && sizeof(JCOEF) == 2 && BITS_IN_JSAMPLE == 8 &&
           sizeof(JDIMENSION) == 4 && sizeof(IFAST_MULT_TYPE) == 2;
}
GLOBAL(int) jsimd_can_idct_float(void) { return 0; }
GLOBAL(void) jsimd_idct_2x2(j_decompress_ptr cinfo, jpeg_component_info *compptr,
                            JCOEFPTR coef_block, JSAMPARRAY output_buf, JDIMENSION output_col) {
    (void)cinfo;
    jsimd_idct_2x2_neon(compptr->dct_table, coef_block, output_buf, output_col);
}
GLOBAL(void) jsimd_idct_4x4(j_decompress_ptr cinfo, jpeg_component_info *compptr,
                            JCOEFPTR coef_block, JSAMPARRAY output_buf, JDIMENSION output_col) {
    (void)cinfo;
    jsimd_idct_4x4_neon(compptr->dct_table, coef_block, output_buf, output_col);
}
GLOBAL(void) jsimd_idct_islow(j_decompress_ptr cinfo, jpeg_component_info *compptr,
                              JCOEFPTR coef_block, JSAMPARRAY output_buf, JDIMENSION output_col) {
    (void)cinfo;
    jsimd_idct_islow_neon(compptr->dct_table, coef_block, output_buf, output_col);
}
GLOBAL(void) jsimd_idct_ifast(j_decompress_ptr cinfo, jpeg_component_info *compptr,
                              JCOEFPTR coef_block, JSAMPARRAY output_buf, JDIMENSION output_col) {
    (void)cinfo;
    jsimd_idct_ifast_neon(compptr->dct_table, coef_block, output_buf, output_col);
}
GLOBAL(void) jsimd_idct_float(j_decompress_ptr cinfo, jpeg_component_info *compptr,
                              JCOEFPTR coef_block, JSAMPARRAY output_buf, JDIMENSION output_col) {
    (void)cinfo; (void)compptr; (void)coef_block; (void)output_buf; (void)output_col;
}
#endif /* KINDLE_LJT_NEON */

/* 12-bit / 16-bit / lossless decompression stubs: never invoked for 8-bit lossy
 * JPEGs, and safely trap into setjmp -> Rust fallback if ever triggered. */
#define KINDLE_UNSUPPORTED_INIT1(name) \
    GLOBAL(void) name(j_decompress_ptr cinfo) { ERREXIT(cinfo, JERR_NOT_COMPILED); }
#define KINDLE_UNSUPPORTED_INIT2(name) \
    GLOBAL(void) name(j_decompress_ptr cinfo, boolean need_full_buffer) { \
        (void)need_full_buffer; ERREXIT(cinfo, JERR_NOT_COMPILED); \
    }

KINDLE_UNSUPPORTED_INIT2(j12init_d_main_controller)
KINDLE_UNSUPPORTED_INIT2(j12init_d_coef_controller)
KINDLE_UNSUPPORTED_INIT2(j12init_d_post_controller)
KINDLE_UNSUPPORTED_INIT1(j12init_inverse_dct)
KINDLE_UNSUPPORTED_INIT1(j12init_upsampler)
KINDLE_UNSUPPORTED_INIT1(j12init_color_deconverter)
KINDLE_UNSUPPORTED_INIT1(j12init_1pass_quantizer)
KINDLE_UNSUPPORTED_INIT1(j12init_2pass_quantizer)
KINDLE_UNSUPPORTED_INIT1(j12init_merged_upsampler)
#ifdef D_LOSSLESS_SUPPORTED
KINDLE_UNSUPPORTED_INIT2(j16init_d_main_controller)
KINDLE_UNSUPPORTED_INIT2(j16init_d_post_controller)
KINDLE_UNSUPPORTED_INIT1(j16init_upsampler)
KINDLE_UNSUPPORTED_INIT1(j16init_color_deconverter)
KINDLE_UNSUPPORTED_INIT2(jinit_d_diff_controller)
KINDLE_UNSUPPORTED_INIT2(j12init_d_diff_controller)
KINDLE_UNSUPPORTED_INIT2(j16init_d_diff_controller)
KINDLE_UNSUPPORTED_INIT1(jinit_lhuff_decoder)
KINDLE_UNSUPPORTED_INIT1(jinit_lossless_decompressor)
KINDLE_UNSUPPORTED_INIT1(j12init_lossless_decompressor)
KINDLE_UNSUPPORTED_INIT1(j16init_lossless_decompressor)
#endif

static void convert_rgb_strip(uint8_t *dst, const uint8_t *src, size_t count, int reader_luma) {
#ifdef KINDLE_LJT_NEON
    if (reader_luma) {
        kindle_neon_rgb8_luma_rec709(dst, src, count);
    } else {
        kindle_neon_rgb8_luma_exact(dst, src, count);
    }
#else
    if (reader_luma) {
        for (size_t i = 0; i < count; ++i) {
            const uint8_t *p = src + 3 * i;
            dst[i] = (uint8_t)((54u * p[0] + 183u * p[1] + 19u * p[2] + 128u) >> 8);
        }
    } else {
        for (size_t i = 0; i < count; ++i) {
            const uint8_t *p = src + 3 * i;
            dst[i] = (uint8_t)((2126u * p[0] + 7152u * p[1] + 722u * p[2]) / 10000u);
        }
    }
#endif
}

typedef struct {
    struct jpeg_error_mgr pub;
    jmp_buf env;
} kindle_jpeg_error;

static void kindle_jpeg_error_exit(j_common_ptr cinfo) {
    kindle_jpeg_error *err = (kindle_jpeg_error *)cinfo->err;
    longjmp(err->env, 1);
}

static void kindle_jpeg_output_message(j_common_ptr cinfo) {
    (void)cinfo;
}

/* Status codes returned to Rust. */
enum {
    KINDLE_TJ_OK = 0,
    KINDLE_TJ_UNSUPPORTED = 1,
    KINDLE_TJ_LIMIT = 2,
    KINDLE_TJ_CANCELLED = 3,
    KINDLE_TJ_ERROR = 4
};

typedef uint8_t *(*kindle_alloc_gray_fn)(void *ctx, uint32_t width, uint32_t height);
typedef int (*kindle_cancel_fn)(void *ctx);

int kindle_turbo_jpeg_decode_gray_scaled(
    const uint8_t *src,
    size_t src_len,
    uint32_t max_w,
    uint32_t max_h,
    uint64_t max_pixels,
    uint32_t target_w,
    uint32_t target_h,
    int reader_luma,
    kindle_alloc_gray_fn alloc_cb,
    void *alloc_ctx,
    kindle_cancel_fn cancel_cb,
    void *cancel_ctx
) {
    if (!src || src_len < 2 || src[0] != 0xFF || src[1] != 0xD8 || !alloc_cb) {
        return KINDLE_TJ_UNSUPPORTED;
    }

    struct jpeg_decompress_struct cinfo;
    kindle_jpeg_error jerr;
    uint8_t *volatile strip = NULL;

    cinfo.err = jpeg_std_error(&jerr.pub);
    jerr.pub.error_exit = kindle_jpeg_error_exit;
    jerr.pub.output_message = kindle_jpeg_output_message;

    if (setjmp(jerr.env)) {
        free(strip);
        jpeg_destroy_decompress(&cinfo);
        return KINDLE_TJ_ERROR;
    }

    jpeg_create_decompress(&cinfo);
    jpeg_mem_src(&cinfo, src, (unsigned long)src_len);

    if (jpeg_read_header(&cinfo, TRUE) != JPEG_HEADER_OK) {
        jpeg_destroy_decompress(&cinfo);
        return KINDLE_TJ_ERROR;
    }

    if (cinfo.data_precision != 8) {
        jpeg_destroy_decompress(&cinfo);
        return KINDLE_TJ_UNSUPPORTED;
    }

    if (cinfo.jpeg_color_space != JCS_GRAYSCALE &&
        cinfo.jpeg_color_space != JCS_YCbCr &&
        cinfo.jpeg_color_space != JCS_RGB) {
        jpeg_destroy_decompress(&cinfo);
        return KINDLE_TJ_UNSUPPORTED;
    }

    uint32_t width = (uint32_t)cinfo.image_width;
    uint32_t height = (uint32_t)cinfo.image_height;
    if (width == 0 || height == 0 || width > max_w || height > max_h ||
        (uint64_t)width * (uint64_t)height > max_pixels) {
        jpeg_destroy_decompress(&cinfo);
        return KINDLE_TJ_LIMIT;
    }

    if (cancel_cb && cancel_cb(cancel_ctx)) {
        jpeg_destroy_decompress(&cinfo);
        return KINDLE_TJ_CANCELLED;
    }

    cinfo.dct_method = JDCT_ISLOW;
    /* For reader pages (reader_luma != 0), decode YCbCr JPEGs straight to
     * JCS_GRAYSCALE so libjpeg-turbo skips Cb/Cr IDCT, chroma upsampling,
     * YCbCr->RGB conversion, and RGB->luma conversion. Cover decoding keeps
     * exact BT.709 RGB->luma parity with the reference image crate path. */
    const int direct_gray = (cinfo.jpeg_color_space == JCS_GRAYSCALE) ||
                            (reader_luma && cinfo.jpeg_color_space == JCS_YCbCr);
    cinfo.out_color_space = direct_gray ? JCS_GRAYSCALE : JCS_RGB;

    /* Optional DCT-domain prescaling: pick the smallest scale_num/8 fraction
     * (1/8 .. 8/8) whose exact libjpeg-turbo output dimensions still cover
     * (target_w, target_h). Never upscale beyond 8/8. */
    if (target_w > 0 && target_h > 0 && width > target_w && height > target_h) {
        cinfo.scale_denom = 8;
        for (unsigned int num = 1; num <= 8; ++num) {
            cinfo.scale_num = num;
            jpeg_calc_output_dimensions(&cinfo);
            if ((uint32_t)cinfo.output_width >= target_w &&
                (uint32_t)cinfo.output_height >= target_h) {
                break;
            }
        }
    }

    jpeg_start_decompress(&cinfo);

    width = (uint32_t)cinfo.output_width;
    height = (uint32_t)cinfo.output_height;
    if (width == 0 || height == 0 || width > max_w || height > max_h ||
        (uint64_t)width * (uint64_t)height > max_pixels) {
        jpeg_destroy_decompress(&cinfo);
        return KINDLE_TJ_LIMIT;
    }

    uint8_t *out = alloc_cb(alloc_ctx, width, height);
    if (!out) {
        jpeg_destroy_decompress(&cinfo);
        return KINDLE_TJ_ERROR;
    }

    enum { STRIP_ROWS = 16 };
    JSAMPROW rows[STRIP_ROWS];

    if (direct_gray) {
        while (cinfo.output_scanline < cinfo.output_height) {
            if (cancel_cb && cancel_cb(cancel_ctx)) {
                jpeg_destroy_decompress(&cinfo);
                return KINDLE_TJ_CANCELLED;
            }
            JDIMENSION y = cinfo.output_scanline;
            JDIMENSION todo = cinfo.output_height - y;
            if (todo > STRIP_ROWS) todo = STRIP_ROWS;
            for (JDIMENSION i = 0; i < todo; ++i) {
                rows[i] = out + (size_t)(y + i) * (size_t)width;
            }
            JDIMENSION got = jpeg_read_scanlines(&cinfo, rows, todo);
            if (got == 0) {
                jpeg_destroy_decompress(&cinfo);
                return KINDLE_TJ_ERROR;
            }
        }
    } else {
        size_t row_stride = (size_t)width * 3u;
        size_t strip_bytes = row_stride * (size_t)STRIP_ROWS;
        uint8_t *rgb_strip = (uint8_t *)malloc(strip_bytes);
        if (!rgb_strip) {
            jpeg_destroy_decompress(&cinfo);
            return KINDLE_TJ_ERROR;
        }
        strip = rgb_strip;
        for (JDIMENSION i = 0; i < STRIP_ROWS; ++i) {
            rows[i] = rgb_strip + (size_t)i * row_stride;
        }
        while (cinfo.output_scanline < cinfo.output_height) {
            if (cancel_cb && cancel_cb(cancel_ctx)) {
                free(strip);
                strip = NULL;
                jpeg_destroy_decompress(&cinfo);
                return KINDLE_TJ_CANCELLED;
            }
            JDIMENSION y = cinfo.output_scanline;
            JDIMENSION todo = cinfo.output_height - y;
            if (todo > STRIP_ROWS) todo = STRIP_ROWS;
            JDIMENSION got = jpeg_read_scanlines(&cinfo, rows, todo);
            if (got == 0) {
                free(strip);
                strip = NULL;
                jpeg_destroy_decompress(&cinfo);
                return KINDLE_TJ_ERROR;
            }
            convert_rgb_strip(
                out + (size_t)y * (size_t)width,
                rgb_strip,
                (size_t)got * (size_t)width,
                reader_luma
            );
        }
        free(strip);
        strip = NULL;
    }

    jpeg_finish_decompress(&cinfo);
    jpeg_destroy_decompress(&cinfo);
    return KINDLE_TJ_OK;
}

int kindle_turbo_jpeg_decode_gray(
    const uint8_t *src,
    size_t src_len,
    uint32_t max_w,
    uint32_t max_h,
    uint64_t max_pixels,
    int reader_luma,
    kindle_alloc_gray_fn alloc_cb,
    void *alloc_ctx,
    kindle_cancel_fn cancel_cb,
    void *cancel_ctx
) {
    return kindle_turbo_jpeg_decode_gray_scaled(
        src,
        src_len,
        max_w,
        max_h,
        max_pixels,
        0,
        0,
        reader_luma,
        alloc_cb,
        alloc_ctx,
        cancel_cb,
        cancel_ctx
    );
}
