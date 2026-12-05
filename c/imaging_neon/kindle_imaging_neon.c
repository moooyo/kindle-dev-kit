#include "kindle_imaging_neon.h"

#if defined(__ARM_NEON) || defined(__ARM_NEON__)
#include <arm_neon.h>
#define KINDLE_HAS_NEON 1
#else
#define KINDLE_HAS_NEON 0
#endif

void kindle_neon_rgb8_luma_rec709(uint8_t *restrict out, const uint8_t *restrict src, size_t count) {
    size_t x = 0;
#if KINDLE_HAS_NEON
    const uint8x8_t wr = vdup_n_u8(54);
    const uint8x8_t wg = vdup_n_u8(183);
    const uint8x8_t wb = vdup_n_u8(19);
    for (; count - x >= 8; x += 8) {
        uint8x8x3_t rgb = vld3_u8(src + 3 * x);
        uint16x8_t sum = vmull_u8(rgb.val[0], wr);
        sum = vmlal_u8(sum, rgb.val[1], wg);
        sum = vmlal_u8(sum, rgb.val[2], wb);
        vst1_u8(out + x, vrshrn_n_u16(sum, 8));
    }
#endif
    for (; x < count; ++x) {
        const uint8_t *p = src + 3 * x;
        out[x] = (uint8_t)((54u * p[0] + 183u * p[1] + 19u * p[2] + 128u) >> 8);
    }
}

#if KINDLE_HAS_NEON
static inline uint16x4_t exact_luma4(uint16x4_t r, uint16x4_t g, uint16x4_t b) {
    uint32x4_t n = vmull_n_u16(r, 1063);
    n = vmlal_n_u16(n, g, 3576);
    n = vmlal_n_u16(n, b, 361);
    int32x4_t q = vqdmulhq_n_s32(vreinterpretq_s32_u32(n), 429497);
    return vmovn_u32(vreinterpretq_u32_s32(q));
}
#endif

void kindle_neon_rgb8_luma_exact(uint8_t *restrict out, const uint8_t *restrict src, size_t count) {
    size_t x = 0;
#if KINDLE_HAS_NEON
    for (; count - x >= 8; x += 8) {
        uint8x8x3_t rgb = vld3_u8(src + 3 * x);
        uint16x8_t r = vmovl_u8(rgb.val[0]);
        uint16x8_t g = vmovl_u8(rgb.val[1]);
        uint16x8_t b = vmovl_u8(rgb.val[2]);
        uint16x4_t lo = exact_luma4(vget_low_u16(r), vget_low_u16(g), vget_low_u16(b));
        uint16x4_t hi = exact_luma4(vget_high_u16(r), vget_high_u16(g), vget_high_u16(b));
        vst1_u8(out + x, vmovn_u16(vcombine_u16(lo, hi)));
    }
#endif
    for (; x < count; ++x) {
        const uint8_t *p = src + 3 * x;
        out[x] = (uint8_t)((2126u * p[0] + 7152u * p[1] + 722u * p[2]) / 10000u);
    }
}

void kindle_neon_weighted_rows_f32(float *restrict out, const uint8_t *restrict src,
                                   size_t width, size_t stride,
                                   const float *restrict weights, size_t taps) {
    if (taps == 0) return;
    size_t x = 0;
#if KINDLE_HAS_NEON
    for (; width - x >= 8; x += 8) {
        float32x4_t lo = vld1q_f32(out + x);
        float32x4_t hi = vld1q_f32(out + x + 4);
        for (size_t t = 0; t < taps; ++t) {
            uint16x8_t u = vmovl_u8(vld1_u8(src + t * stride + x));
            float32x4_t a = vcvtq_f32_u32(vmovl_u16(vget_low_u16(u)));
            float32x4_t b = vcvtq_f32_u32(vmovl_u16(vget_high_u16(u)));
            lo = vaddq_f32(lo, vmulq_n_f32(a, weights[t]));
            hi = vaddq_f32(hi, vmulq_n_f32(b, weights[t]));
        }
        vst1q_f32(out + x, lo);
        vst1q_f32(out + x + 4, hi);
    }
#endif
    for (; x < width; ++x) {
        float sum = out[x];
        for (size_t t = 0; t < taps; ++t) sum += (float)src[t * stride + x] * weights[t];
        out[x] = sum;
    }
}

void kindle_neon_weighted_rows_init_f32(float *restrict out, const uint8_t *restrict src,
                                        size_t width, size_t stride,
                                        const float *restrict weights, size_t taps) {
    if (taps == 0) {
        for (size_t x = 0; x < width; ++x) out[x] = 0.0f;
        return;
    }
    size_t x = 0;
    const float w0 = weights[0];
#if KINDLE_HAS_NEON
    for (; width - x >= 8; x += 8) {
        uint16x8_t u0 = vmovl_u8(vld1_u8(src + x));
        float32x4_t lo = vmulq_n_f32(vcvtq_f32_u32(vmovl_u16(vget_low_u16(u0))), w0);
        float32x4_t hi = vmulq_n_f32(vcvtq_f32_u32(vmovl_u16(vget_high_u16(u0))), w0);
        for (size_t t = 1; t < taps; ++t) {
            uint16x8_t u = vmovl_u8(vld1_u8(src + t * stride + x));
            float32x4_t a = vcvtq_f32_u32(vmovl_u16(vget_low_u16(u)));
            float32x4_t b = vcvtq_f32_u32(vmovl_u16(vget_high_u16(u)));
            lo = vaddq_f32(lo, vmulq_n_f32(a, weights[t]));
            hi = vaddq_f32(hi, vmulq_n_f32(b, weights[t]));
        }
        vst1q_f32(out + x, lo);
        vst1q_f32(out + x + 4, hi);
    }
#endif
    for (; x < width; ++x) {
        float sum = (float)src[x] * w0;
        for (size_t t = 1; t < taps; ++t) sum += (float)src[t * stride + x] * weights[t];
        out[x] = sum;
    }
}

void kindle_neon_vert_q8_strided(uint16_t *restrict out, const uint8_t *restrict src,
                                 size_t width, size_t stride,
                                 const uint16_t *restrict weights, size_t taps) {
    if (taps == 0) {
        for (size_t x = 0; x < width; ++x) out[x] = 0;
        return;
    }
    size_t x = 0;
#if KINDLE_HAS_NEON
    for (; width - x >= 16; x += 16) {
        uint16x8_t lo = vdupq_n_u16(0);
        uint16x8_t hi = vdupq_n_u16(0);
        for (size_t t = 0; t < taps; ++t) {
            uint16_t w = weights[t];
            if (w == 0) continue;
            uint8x16_t px = vld1q_u8(src + t * stride + x);
            lo = vmlaq_n_u16(lo, vmovl_u8(vget_low_u8(px)), w);
            hi = vmlaq_n_u16(hi, vmovl_u8(vget_high_u8(px)), w);
        }
        vst1q_u16(out + x, lo);
        vst1q_u16(out + x + 8, hi);
    }
#endif
    for (; x < width; ++x) {
        uint32_t sum = 0;
        for (size_t t = 0; t < taps; ++t) sum += (uint32_t)src[t * stride + x] * weights[t];
        out[x] = (uint16_t)sum;
    }
}

size_t kindle_neon_find_first_below(const uint8_t *row, size_t len, uint8_t threshold) {
    size_t x = 0;
#if KINDLE_HAS_NEON
    uint8x16_t thresh = vdupq_n_u8(threshold);
    for (; len - x >= 16; x += 16) {
        uint8x16_t cmp = vcltq_u8(vld1q_u8(row + x), thresh);
        uint64x2_t bits = vreinterpretq_u64_u8(cmp);
        if ((vgetq_lane_u64(bits, 0) | vgetq_lane_u64(bits, 1)) != 0) {
            for (size_t i = 0; i < 16; ++i) {
                if (row[x + i] < threshold) return x + i;
            }
        }
    }
#endif
    for (; x < len; ++x) {
        if (row[x] < threshold) return x;
    }
    return len;
}

size_t kindle_neon_find_last_below(const uint8_t *row, size_t len, uint8_t threshold) {
    size_t x = len;
#if KINDLE_HAS_NEON
    uint8x16_t thresh = vdupq_n_u8(threshold);
    while (x >= 16) {
        size_t base = x - 16;
        uint8x16_t cmp = vcltq_u8(vld1q_u8(row + base), thresh);
        uint64x2_t bits = vreinterpretq_u64_u8(cmp);
        if ((vgetq_lane_u64(bits, 0) | vgetq_lane_u64(bits, 1)) != 0) {
            for (size_t i = 16; i > 0; --i) {
                if (row[base + i - 1] < threshold) return base + i - 1;
            }
        }
        x = base;
    }
#endif
    while (x > 0) {
        --x;
        if (row[x] < threshold) return x;
    }
    return len;
}

void kindle_neon_gray8_to_rgb8(uint8_t *restrict out, const uint8_t *restrict src, size_t count) {
    size_t x = 0;
#if KINDLE_HAS_NEON
    for (; count - x >= 16; x += 16) {
        uint8x16_t g = vld1q_u8(src + x);
        uint8x16x3_t rgb = {{g, g, g}};
        vst3q_u8(out + 3 * x, rgb);
    }
#endif
    for (; x < count; ++x) {
        uint8_t v = src[x];
        out[3 * x] = v;
        out[3 * x + 1] = v;
        out[3 * x + 2] = v;
    }
}
