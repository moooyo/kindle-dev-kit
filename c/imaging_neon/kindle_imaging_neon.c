#include "kindle_imaging_neon.h"

#include <string.h>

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

/* Exact division-free `t / 255` for all `0 <= t <= 65534`: `(t + 1 + (t >> 8)) >> 8`. */
static inline uint8_t composite_on_white_scalar(uint8_t luma, uint8_t alpha) {
    uint32_t a = alpha;
    uint32_t t = (uint32_t)luma * a + 255u * (255u - a) + 127u;
    return (uint8_t)((t + 1u + (t >> 8)) >> 8);
}

#if KINDLE_HAS_NEON
static inline uint8x8_t composite_on_white_neon8(uint8x8_t luma, uint8x8_t alpha) {
    const uint8x8_t white = vdup_n_u8(255);
    const uint16x8_t c128 = vdupq_n_u16(128);
    uint8x8_t inv = vsub_u8(white, alpha);
    /* t = luma * alpha + 255 * inv + 127; t + 1 = luma * alpha + 255 * inv + 128. */
    uint16x8_t t1 = vmlal_u8(c128, luma, alpha);
    t1 = vmlal_u8(t1, white, inv);
    /* Since 127 <= t <= 65152, ((t + 1 + (t >> 8)) >> 8) == ((t1 + ((t1 - 1) >> 8)) >> 8). */
    uint16x8_t t = vsubq_u16(t1, vdupq_n_u16(1));
    uint16x8_t q = vaddq_u16(t1, vshrq_n_u16(t, 8));
    return vshrn_n_u16(q, 8);
}
#endif

void kindle_neon_rgba8_luma_rec709_on_white(uint8_t *restrict out, const uint8_t *restrict src, size_t count) {
    size_t x = 0;
#if KINDLE_HAS_NEON
    const uint8x8_t wr = vdup_n_u8(54);
    const uint8x8_t wg = vdup_n_u8(183);
    const uint8x8_t wb = vdup_n_u8(19);
    for (; count - x >= 8; x += 8) {
        uint8x8x4_t rgba = vld4_u8(src + 4 * x);
        uint16x8_t sum = vmull_u8(rgba.val[0], wr);
        sum = vmlal_u8(sum, rgba.val[1], wg);
        sum = vmlal_u8(sum, rgba.val[2], wb);
        uint8x8_t luma = vrshrn_n_u16(sum, 8);
        vst1_u8(out + x, composite_on_white_neon8(luma, rgba.val[3]));
    }
#endif
    for (; x < count; ++x) {
        const uint8_t *p = src + 4 * x;
        uint8_t luma = (uint8_t)((54u * p[0] + 183u * p[1] + 19u * p[2] + 128u) >> 8);
        out[x] = composite_on_white_scalar(luma, p[3]);
    }
}

void kindle_neon_lumaa8_on_white(uint8_t *restrict out, const uint8_t *restrict src, size_t count) {
    size_t x = 0;
#if KINDLE_HAS_NEON
    for (; count - x >= 8; x += 8) {
        uint8x8x2_t ya = vld2_u8(src + 2 * x);
        vst1_u8(out + x, composite_on_white_neon8(ya.val[0], ya.val[1]));
    }
#endif
    for (; x < count; ++x) {
        const uint8_t *p = src + 2 * x;
        out[x] = composite_on_white_scalar(p[0], p[1]);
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

void kindle_neon_vert_q15_to_q7_strided(uint16_t *restrict out, const uint8_t *restrict src,
                                        size_t width, size_t stride,
                                        const uint16_t *restrict weights, size_t taps) {
    if (taps == 0) {
        for (size_t x = 0; x < width; ++x) out[x] = 0;
        return;
    }
    size_t x = 0;
#if KINDLE_HAS_NEON
    if (taps == 1) {
        const uint16_t w0 = weights[0];
        if (w0 == 32768u) {
            for (; width - x >= 16; x += 16) {
                uint8x16_t px = vld1q_u8(src + x);
                vst1q_u16(out + x, vshll_n_u8(vget_low_u8(px), 7));
                vst1q_u16(out + x + 8, vshll_n_u8(vget_high_u8(px), 7));
            }
        } else {
            for (; width - x >= 16; x += 16) {
                uint8x16_t px = vld1q_u8(src + x);
                uint16x8_t p0 = vmovl_u8(vget_low_u8(px));
                uint16x8_t p1 = vmovl_u8(vget_high_u8(px));
                uint16x4_t r0 = vrshrn_n_u32(vmull_n_u16(vget_low_u16(p0), w0), 8);
                uint16x4_t r1 = vrshrn_n_u32(vmull_n_u16(vget_high_u16(p0), w0), 8);
                uint16x4_t r2 = vrshrn_n_u32(vmull_n_u16(vget_low_u16(p1), w0), 8);
                uint16x4_t r3 = vrshrn_n_u32(vmull_n_u16(vget_high_u16(p1), w0), 8);
                vst1q_u16(out + x, vcombine_u16(r0, r1));
                vst1q_u16(out + x + 8, vcombine_u16(r2, r3));
            }
        }
    } else if (taps == 2) {
        const uint16_t w0 = weights[0];
        const uint16_t w1 = weights[1];
        const uint8_t *s0 = src;
        const uint8_t *s1 = src + stride;
        for (; width - x >= 16; x += 16) {
            uint8x16_t b0 = vld1q_u8(s0 + x);
            uint8x16_t b1 = vld1q_u8(s1 + x);
            uint16x8_t a0 = vmovl_u8(vget_low_u8(b0));
            uint16x8_t a1 = vmovl_u8(vget_low_u8(b1));
            uint32x4_t lo = vmlal_n_u16(vmull_n_u16(vget_low_u16(a0), w0), vget_low_u16(a1), w1);
            uint32x4_t hi = vmlal_n_u16(vmull_n_u16(vget_high_u16(a0), w0), vget_high_u16(a1), w1);
            vst1q_u16(out + x, vcombine_u16(vrshrn_n_u32(lo, 8), vrshrn_n_u32(hi, 8)));

            uint16x8_t c0 = vmovl_u8(vget_high_u8(b0));
            uint16x8_t c1 = vmovl_u8(vget_high_u8(b1));
            lo = vmlal_n_u16(vmull_n_u16(vget_low_u16(c0), w0), vget_low_u16(c1), w1);
            hi = vmlal_n_u16(vmull_n_u16(vget_high_u16(c0), w0), vget_high_u16(c1), w1);
            vst1q_u16(out + x + 8, vcombine_u16(vrshrn_n_u32(lo, 8), vrshrn_n_u32(hi, 8)));
        }
    } else if (taps == 3) {
        const uint16_t w0 = weights[0];
        const uint16_t w1 = weights[1];
        const uint16_t w2 = weights[2];
        const uint8_t *s0 = src;
        const uint8_t *s1 = src + stride;
        const uint8_t *s2 = src + 2u * stride;
        for (; width - x >= 16; x += 16) {
            uint8x16_t b0 = vld1q_u8(s0 + x);
            uint8x16_t b1 = vld1q_u8(s1 + x);
            uint8x16_t b2 = vld1q_u8(s2 + x);
            uint16x8_t a0 = vmovl_u8(vget_low_u8(b0));
            uint16x8_t a1 = vmovl_u8(vget_low_u8(b1));
            uint16x8_t a2 = vmovl_u8(vget_low_u8(b2));
            uint32x4_t lo = vmull_n_u16(vget_low_u16(a0), w0);
            uint32x4_t hi = vmull_n_u16(vget_high_u16(a0), w0);
            lo = vmlal_n_u16(lo, vget_low_u16(a1), w1);
            hi = vmlal_n_u16(hi, vget_high_u16(a1), w1);
            lo = vmlal_n_u16(lo, vget_low_u16(a2), w2);
            hi = vmlal_n_u16(hi, vget_high_u16(a2), w2);
            vst1q_u16(out + x, vcombine_u16(vrshrn_n_u32(lo, 8), vrshrn_n_u32(hi, 8)));

            uint16x8_t c0 = vmovl_u8(vget_high_u8(b0));
            uint16x8_t c1 = vmovl_u8(vget_high_u8(b1));
            uint16x8_t c2 = vmovl_u8(vget_high_u8(b2));
            lo = vmull_n_u16(vget_low_u16(c0), w0);
            hi = vmull_n_u16(vget_high_u16(c0), w0);
            lo = vmlal_n_u16(lo, vget_low_u16(c1), w1);
            hi = vmlal_n_u16(hi, vget_high_u16(c1), w1);
            lo = vmlal_n_u16(lo, vget_low_u16(c2), w2);
            hi = vmlal_n_u16(hi, vget_high_u16(c2), w2);
            vst1q_u16(out + x + 8, vcombine_u16(vrshrn_n_u32(lo, 8), vrshrn_n_u32(hi, 8)));
        }
    }
    for (; width - x >= 8; x += 8) {
        uint16x8_t p0 = vmovl_u8(vld1_u8(src + x));
        uint32x4_t lo = vmull_n_u16(vget_low_u16(p0), weights[0]);
        uint32x4_t hi = vmull_n_u16(vget_high_u16(p0), weights[0]);
        for (size_t t = 1; t < taps; ++t) {
            uint16_t w = weights[t];
            if (w == 0) continue;
            uint16x8_t pt = vmovl_u8(vld1_u8(src + t * stride + x));
            lo = vmlal_n_u16(lo, vget_low_u16(pt), w);
            hi = vmlal_n_u16(hi, vget_high_u16(pt), w);
        }
        uint16x4_t rlo = vrshrn_n_u32(lo, 8);
        uint16x4_t rhi = vrshrn_n_u32(hi, 8);
        vst1q_u16(out + x, vcombine_u16(rlo, rhi));
    }
#endif
    for (; x < width; ++x) {
        uint32_t sum = 0;
        for (size_t t = 0; t < taps; ++t) {
            sum += (uint32_t)src[t * stride + x] * (uint32_t)weights[t];
        }
        out[x] = (uint16_t)((sum + 128u) >> 8);
    }
}

void kindle_neon_pack4_u16(uint16_t *restrict dst_packed4,
                           const uint16_t *restrict r0, const uint16_t *restrict r1,
                           const uint16_t *restrict r2, const uint16_t *restrict r3,
                           size_t width) {
    size_t x = 0;
#if KINDLE_HAS_NEON
    for (; width - x >= 8; x += 8) {
        uint16x8x4_t rows;
        rows.val[0] = vld1q_u16(r0 + x);
        rows.val[1] = vld1q_u16(r1 + x);
        rows.val[2] = vld1q_u16(r2 + x);
        rows.val[3] = vld1q_u16(r3 + x);
        vst4q_u16(dst_packed4 + 4 * x, rows);
    }
    for (; width - x >= 4; x += 4) {
        uint16x4x4_t rows;
        rows.val[0] = vld1_u16(r0 + x);
        rows.val[1] = vld1_u16(r1 + x);
        rows.val[2] = vld1_u16(r2 + x);
        rows.val[3] = vld1_u16(r3 + x);
        vst4_u16(dst_packed4 + 4 * x, rows);
    }
#endif
    for (; x < width; ++x) {
        dst_packed4[4 * x] = r0[x];
        dst_packed4[4 * x + 1] = r1[x];
        dst_packed4[4 * x + 2] = r2[x];
        dst_packed4[4 * x + 3] = r3[x];
    }
}

#if KINDLE_HAS_NEON
static inline void store_q15_horiz_4(uint32x4_t acc,
                                     uint8_t *out0, uint8_t *out1,
                                     uint8_t *out2, uint8_t *out3,
                                     size_t x) {
    uint16x4_t q = vqmovn_u32(vrshrq_n_u32(acc, 22));
    uint8x8_t px = vqmovn_u16(vcombine_u16(q, q));
    out0[x] = vget_lane_u8(px, 0);
    out1[x] = vget_lane_u8(px, 1);
    out2[x] = vget_lane_u8(px, 2);
    out3[x] = vget_lane_u8(px, 3);
}

static inline uint8x8x2_t pack_q15_horiz_4cols(uint32x4_t a0, uint32x4_t a1,
                                               uint32x4_t a2, uint32x4_t a3) {
    uint16x8_t q01 = vcombine_u16(vqmovn_u32(vrshrq_n_u32(a0, 22)),
                                  vqmovn_u32(vrshrq_n_u32(a1, 22)));
    uint16x8_t q23 = vcombine_u16(vqmovn_u32(vrshrq_n_u32(a2, 22)),
                                  vqmovn_u32(vrshrq_n_u32(a3, 22)));
    return vuzp_u8(vqmovn_u16(q01), vqmovn_u16(q23));
}

static inline void store_q15_horiz_4x8(uint8x8x2_t u_lo, uint8x8x2_t u_hi,
                                       uint8_t *out0, uint8_t *out1,
                                       uint8_t *out2, uint8_t *out3,
                                       size_t x) {
    uint8x8x2_t r02 = vuzp_u8(u_lo.val[0], u_hi.val[0]);
    uint8x8x2_t r13 = vuzp_u8(u_lo.val[1], u_hi.val[1]);
    vst1_u8(out0 + x, r02.val[0]);
    vst1_u8(out1 + x, r13.val[0]);
    vst1_u8(out2 + x, r02.val[1]);
    vst1_u8(out3 + x, r13.val[1]);
}

static inline uint32x4_t eval_q15_horiz_2(const uint16_t *src_packed4, uint32_t first,
                                          const uint16_t *wp) {
    const uint16_t *sp = src_packed4 + (size_t)first * 4u;
    uint32x4_t acc = vmull_n_u16(vld1_u16(sp), wp[0]);
    return vmlal_n_u16(acc, vld1_u16(sp + 4), wp[1]);
}

static inline uint32x4_t eval_q15_horiz_3(const uint16_t *src_packed4, uint32_t first,
                                          const uint16_t *wp) {
    const uint16_t *sp = src_packed4 + (size_t)first * 4u;
    uint32x4_t acc = vmull_n_u16(vld1_u16(sp), wp[0]);
    acc = vmlal_n_u16(acc, vld1_u16(sp + 4), wp[1]);
    return vmlal_n_u16(acc, vld1_u16(sp + 8), wp[2]);
}

static inline uint32x4_t eval_q15_horiz_4(const uint16_t *src_packed4, uint32_t first,
                                          const uint16_t *wp) {
    const uint16_t *sp = src_packed4 + (size_t)first * 4u;
    uint32x4_t acc = vmull_n_u16(vld1_u16(sp), wp[0]);
    acc = vmlal_n_u16(acc, vld1_u16(sp + 4), wp[1]);
    acc = vmlal_n_u16(acc, vld1_u16(sp + 8), wp[2]);
    return vmlal_n_u16(acc, vld1_u16(sp + 12), wp[3]);
}

static inline uint32x4_t eval_q15_horiz_n(const uint16_t *src_packed4, uint32_t first,
                                          const uint16_t *wp, size_t fixed_taps) {
    const uint16_t *sp = src_packed4 + (size_t)first * 4u;
    uint32x4_t acc = vmull_n_u16(vld1_u16(sp), wp[0]);
    for (size_t t = 1; t < fixed_taps; ++t) {
        acc = vmlal_n_u16(acc, vld1_u16(sp + 4u * t), wp[t]);
    }
    return acc;
}
#else
static inline uint8_t finish_q15_horiz_u8(uint32_t total) {
    uint32_t v = (total + (1u << 21)) >> 22;
    return (uint8_t)(v > 255u ? 255u : v);
}
#endif

void kindle_neon_horiz_q15_4rows(uint8_t *restrict out0, uint8_t *restrict out1,
                                 uint8_t *restrict out2, uint8_t *restrict out3,
                                 const uint16_t *restrict src_packed4,
                                 size_t dst_width,
                                 const uint32_t *restrict first_offsets,
                                 const uint16_t *restrict weights,
                                 size_t fixed_taps) {
    if (fixed_taps == 0) {
        for (size_t x = 0; x < dst_width; ++x) {
            out0[x] = 0;
            out1[x] = 0;
            out2[x] = 0;
            out3[x] = 0;
        }
        return;
    }
#if KINDLE_HAS_NEON
    size_t x = 0;
    if (fixed_taps == 2) {
        for (; dst_width - x >= 8; x += 8) {
            uint16x8x2_t w = vld2q_u16(weights + x * 2u);
            uint16x4_t w0_lo = vget_low_u16(w.val[0]);
            uint16x4_t w1_lo = vget_low_u16(w.val[1]);
            uint16x4_t w0_hi = vget_high_u16(w.val[0]);
            uint16x4_t w1_hi = vget_high_u16(w.val[1]);
            const uint16_t *s0 = src_packed4 + (size_t)first_offsets[x] * 4u;
            const uint16_t *s1 = src_packed4 + (size_t)first_offsets[x + 1] * 4u;
            const uint16_t *s2 = src_packed4 + (size_t)first_offsets[x + 2] * 4u;
            const uint16_t *s3 = src_packed4 + (size_t)first_offsets[x + 3] * 4u;
            uint8x8x2_t u_lo = pack_q15_horiz_4cols(
                vmlal_lane_u16(vmull_lane_u16(vld1_u16(s0), w0_lo, 0), vld1_u16(s0 + 4), w1_lo, 0),
                vmlal_lane_u16(vmull_lane_u16(vld1_u16(s1), w0_lo, 1), vld1_u16(s1 + 4), w1_lo, 1),
                vmlal_lane_u16(vmull_lane_u16(vld1_u16(s2), w0_lo, 2), vld1_u16(s2 + 4), w1_lo, 2),
                vmlal_lane_u16(vmull_lane_u16(vld1_u16(s3), w0_lo, 3), vld1_u16(s3 + 4), w1_lo, 3));
            const uint16_t *s4 = src_packed4 + (size_t)first_offsets[x + 4] * 4u;
            const uint16_t *s5 = src_packed4 + (size_t)first_offsets[x + 5] * 4u;
            const uint16_t *s6 = src_packed4 + (size_t)first_offsets[x + 6] * 4u;
            const uint16_t *s7 = src_packed4 + (size_t)first_offsets[x + 7] * 4u;
            uint8x8x2_t u_hi = pack_q15_horiz_4cols(
                vmlal_lane_u16(vmull_lane_u16(vld1_u16(s4), w0_hi, 0), vld1_u16(s4 + 4), w1_hi, 0),
                vmlal_lane_u16(vmull_lane_u16(vld1_u16(s5), w0_hi, 1), vld1_u16(s5 + 4), w1_hi, 1),
                vmlal_lane_u16(vmull_lane_u16(vld1_u16(s6), w0_hi, 2), vld1_u16(s6 + 4), w1_hi, 2),
                vmlal_lane_u16(vmull_lane_u16(vld1_u16(s7), w0_hi, 3), vld1_u16(s7 + 4), w1_hi, 3));
            store_q15_horiz_4x8(u_lo, u_hi, out0, out1, out2, out3, x);
        }
        for (; x < dst_width; ++x) {
            store_q15_horiz_4(
                eval_q15_horiz_2(src_packed4, first_offsets[x], weights + x * 2u),
                out0, out1, out2, out3, x);
        }
        return;
    }
    if (fixed_taps == 3) {
        for (; dst_width - x >= 8; x += 8) {
            uint16x8x3_t w = vld3q_u16(weights + x * 3u);
            uint16x4_t w0_lo = vget_low_u16(w.val[0]);
            uint16x4_t w1_lo = vget_low_u16(w.val[1]);
            uint16x4_t w2_lo = vget_low_u16(w.val[2]);
            uint16x4_t w0_hi = vget_high_u16(w.val[0]);
            uint16x4_t w1_hi = vget_high_u16(w.val[1]);
            uint16x4_t w2_hi = vget_high_u16(w.val[2]);
            const uint16_t *s0 = src_packed4 + (size_t)first_offsets[x] * 4u;
            const uint16_t *s1 = src_packed4 + (size_t)first_offsets[x + 1] * 4u;
            const uint16_t *s2 = src_packed4 + (size_t)first_offsets[x + 2] * 4u;
            const uint16_t *s3 = src_packed4 + (size_t)first_offsets[x + 3] * 4u;
            uint32x4_t a0 = vmlal_lane_u16(vmlal_lane_u16(vmull_lane_u16(vld1_u16(s0), w0_lo, 0), vld1_u16(s0 + 4), w1_lo, 0), vld1_u16(s0 + 8), w2_lo, 0);
            uint32x4_t a1 = vmlal_lane_u16(vmlal_lane_u16(vmull_lane_u16(vld1_u16(s1), w0_lo, 1), vld1_u16(s1 + 4), w1_lo, 1), vld1_u16(s1 + 8), w2_lo, 1);
            uint32x4_t a2 = vmlal_lane_u16(vmlal_lane_u16(vmull_lane_u16(vld1_u16(s2), w0_lo, 2), vld1_u16(s2 + 4), w1_lo, 2), vld1_u16(s2 + 8), w2_lo, 2);
            uint32x4_t a3 = vmlal_lane_u16(vmlal_lane_u16(vmull_lane_u16(vld1_u16(s3), w0_lo, 3), vld1_u16(s3 + 4), w1_lo, 3), vld1_u16(s3 + 8), w2_lo, 3);
            uint8x8x2_t u_lo = pack_q15_horiz_4cols(a0, a1, a2, a3);
            const uint16_t *s4 = src_packed4 + (size_t)first_offsets[x + 4] * 4u;
            const uint16_t *s5 = src_packed4 + (size_t)first_offsets[x + 5] * 4u;
            const uint16_t *s6 = src_packed4 + (size_t)first_offsets[x + 6] * 4u;
            const uint16_t *s7 = src_packed4 + (size_t)first_offsets[x + 7] * 4u;
            uint32x4_t a4 = vmlal_lane_u16(vmlal_lane_u16(vmull_lane_u16(vld1_u16(s4), w0_hi, 0), vld1_u16(s4 + 4), w1_hi, 0), vld1_u16(s4 + 8), w2_hi, 0);
            uint32x4_t a5 = vmlal_lane_u16(vmlal_lane_u16(vmull_lane_u16(vld1_u16(s5), w0_hi, 1), vld1_u16(s5 + 4), w1_hi, 1), vld1_u16(s5 + 8), w2_hi, 1);
            uint32x4_t a6 = vmlal_lane_u16(vmlal_lane_u16(vmull_lane_u16(vld1_u16(s6), w0_hi, 2), vld1_u16(s6 + 4), w1_hi, 2), vld1_u16(s6 + 8), w2_hi, 2);
            uint32x4_t a7 = vmlal_lane_u16(vmlal_lane_u16(vmull_lane_u16(vld1_u16(s7), w0_hi, 3), vld1_u16(s7 + 4), w1_hi, 3), vld1_u16(s7 + 8), w2_hi, 3);
            uint8x8x2_t u_hi = pack_q15_horiz_4cols(a4, a5, a6, a7);
            store_q15_horiz_4x8(u_lo, u_hi, out0, out1, out2, out3, x);
        }
        for (; x < dst_width; ++x) {
            store_q15_horiz_4(
                eval_q15_horiz_3(src_packed4, first_offsets[x], weights + x * 3u),
                out0, out1, out2, out3, x);
        }
        return;
    }
    if (fixed_taps == 4) {
        for (; dst_width - x >= 8; x += 8) {
            uint16x8x4_t w = vld4q_u16(weights + x * 4u);
            uint16x4_t w0_lo = vget_low_u16(w.val[0]);
            uint16x4_t w1_lo = vget_low_u16(w.val[1]);
            uint16x4_t w2_lo = vget_low_u16(w.val[2]);
            uint16x4_t w3_lo = vget_low_u16(w.val[3]);
            uint16x4_t w0_hi = vget_high_u16(w.val[0]);
            uint16x4_t w1_hi = vget_high_u16(w.val[1]);
            uint16x4_t w2_hi = vget_high_u16(w.val[2]);
            uint16x4_t w3_hi = vget_high_u16(w.val[3]);
            const uint16_t *s0 = src_packed4 + (size_t)first_offsets[x] * 4u;
            const uint16_t *s1 = src_packed4 + (size_t)first_offsets[x + 1] * 4u;
            const uint16_t *s2 = src_packed4 + (size_t)first_offsets[x + 2] * 4u;
            const uint16_t *s3 = src_packed4 + (size_t)first_offsets[x + 3] * 4u;
            uint32x4_t a0 = vmlal_lane_u16(vmlal_lane_u16(vmlal_lane_u16(vmull_lane_u16(vld1_u16(s0), w0_lo, 0), vld1_u16(s0 + 4), w1_lo, 0), vld1_u16(s0 + 8), w2_lo, 0), vld1_u16(s0 + 12), w3_lo, 0);
            uint32x4_t a1 = vmlal_lane_u16(vmlal_lane_u16(vmlal_lane_u16(vmull_lane_u16(vld1_u16(s1), w0_lo, 1), vld1_u16(s1 + 4), w1_lo, 1), vld1_u16(s1 + 8), w2_lo, 1), vld1_u16(s1 + 12), w3_lo, 1);
            uint32x4_t a2 = vmlal_lane_u16(vmlal_lane_u16(vmlal_lane_u16(vmull_lane_u16(vld1_u16(s2), w0_lo, 2), vld1_u16(s2 + 4), w1_lo, 2), vld1_u16(s2 + 8), w2_lo, 2), vld1_u16(s2 + 12), w3_lo, 2);
            uint32x4_t a3 = vmlal_lane_u16(vmlal_lane_u16(vmlal_lane_u16(vmull_lane_u16(vld1_u16(s3), w0_lo, 3), vld1_u16(s3 + 4), w1_lo, 3), vld1_u16(s3 + 8), w2_lo, 3), vld1_u16(s3 + 12), w3_lo, 3);
            uint8x8x2_t u_lo = pack_q15_horiz_4cols(a0, a1, a2, a3);
            const uint16_t *s4 = src_packed4 + (size_t)first_offsets[x + 4] * 4u;
            const uint16_t *s5 = src_packed4 + (size_t)first_offsets[x + 5] * 4u;
            const uint16_t *s6 = src_packed4 + (size_t)first_offsets[x + 6] * 4u;
            const uint16_t *s7 = src_packed4 + (size_t)first_offsets[x + 7] * 4u;
            uint32x4_t a4 = vmlal_lane_u16(vmlal_lane_u16(vmlal_lane_u16(vmull_lane_u16(vld1_u16(s4), w0_hi, 0), vld1_u16(s4 + 4), w1_hi, 0), vld1_u16(s4 + 8), w2_hi, 0), vld1_u16(s4 + 12), w3_hi, 0);
            uint32x4_t a5 = vmlal_lane_u16(vmlal_lane_u16(vmlal_lane_u16(vmull_lane_u16(vld1_u16(s5), w0_hi, 1), vld1_u16(s5 + 4), w1_hi, 1), vld1_u16(s5 + 8), w2_hi, 1), vld1_u16(s5 + 12), w3_hi, 1);
            uint32x4_t a6 = vmlal_lane_u16(vmlal_lane_u16(vmlal_lane_u16(vmull_lane_u16(vld1_u16(s6), w0_hi, 2), vld1_u16(s6 + 4), w1_hi, 2), vld1_u16(s6 + 8), w2_hi, 2), vld1_u16(s6 + 12), w3_hi, 2);
            uint32x4_t a7 = vmlal_lane_u16(vmlal_lane_u16(vmlal_lane_u16(vmull_lane_u16(vld1_u16(s7), w0_hi, 3), vld1_u16(s7 + 4), w1_hi, 3), vld1_u16(s7 + 8), w2_hi, 3), vld1_u16(s7 + 12), w3_hi, 3);
            uint8x8x2_t u_hi = pack_q15_horiz_4cols(a4, a5, a6, a7);
            store_q15_horiz_4x8(u_lo, u_hi, out0, out1, out2, out3, x);
        }
        for (; x < dst_width; ++x) {
            store_q15_horiz_4(
                eval_q15_horiz_4(src_packed4, first_offsets[x], weights + x * 4u),
                out0, out1, out2, out3, x);
        }
        return;
    }
    for (; dst_width - x >= 8; x += 8) {
        uint8x8x2_t u_lo = pack_q15_horiz_4cols(
            eval_q15_horiz_n(src_packed4, first_offsets[x], weights + x * fixed_taps, fixed_taps),
            eval_q15_horiz_n(src_packed4, first_offsets[x + 1], weights + (x + 1) * fixed_taps, fixed_taps),
            eval_q15_horiz_n(src_packed4, first_offsets[x + 2], weights + (x + 2) * fixed_taps, fixed_taps),
            eval_q15_horiz_n(src_packed4, first_offsets[x + 3], weights + (x + 3) * fixed_taps, fixed_taps));
        uint8x8x2_t u_hi = pack_q15_horiz_4cols(
            eval_q15_horiz_n(src_packed4, first_offsets[x + 4], weights + (x + 4) * fixed_taps, fixed_taps),
            eval_q15_horiz_n(src_packed4, first_offsets[x + 5], weights + (x + 5) * fixed_taps, fixed_taps),
            eval_q15_horiz_n(src_packed4, first_offsets[x + 6], weights + (x + 6) * fixed_taps, fixed_taps),
            eval_q15_horiz_n(src_packed4, first_offsets[x + 7], weights + (x + 7) * fixed_taps, fixed_taps));
        store_q15_horiz_4x8(u_lo, u_hi, out0, out1, out2, out3, x);
    }
    for (; x < dst_width; ++x) {
        store_q15_horiz_4(
            eval_q15_horiz_n(src_packed4, first_offsets[x], weights + x * fixed_taps, fixed_taps),
            out0, out1, out2, out3, x);
    }
#else
    if (fixed_taps == 2) {
        for (size_t x = 0; x < dst_width; ++x) {
            const uint16_t *sp = src_packed4 + (size_t)first_offsets[x] * 4u;
            const uint32_t w0 = (uint32_t)weights[x * 2u];
            const uint32_t w1 = (uint32_t)weights[x * 2u + 1u];
            out0[x] = finish_q15_horiz_u8((uint32_t)sp[0] * w0 + (uint32_t)sp[4] * w1);
            out1[x] = finish_q15_horiz_u8((uint32_t)sp[1] * w0 + (uint32_t)sp[5] * w1);
            out2[x] = finish_q15_horiz_u8((uint32_t)sp[2] * w0 + (uint32_t)sp[6] * w1);
            out3[x] = finish_q15_horiz_u8((uint32_t)sp[3] * w0 + (uint32_t)sp[7] * w1);
        }
        return;
    }
    if (fixed_taps == 3) {
        for (size_t x = 0; x < dst_width; ++x) {
            const uint16_t *sp = src_packed4 + (size_t)first_offsets[x] * 4u;
            const uint32_t w0 = (uint32_t)weights[x * 3u];
            const uint32_t w1 = (uint32_t)weights[x * 3u + 1u];
            const uint32_t w2 = (uint32_t)weights[x * 3u + 2u];
            out0[x] = finish_q15_horiz_u8((uint32_t)sp[0] * w0 + (uint32_t)sp[4] * w1 + (uint32_t)sp[8] * w2);
            out1[x] = finish_q15_horiz_u8((uint32_t)sp[1] * w0 + (uint32_t)sp[5] * w1 + (uint32_t)sp[9] * w2);
            out2[x] = finish_q15_horiz_u8((uint32_t)sp[2] * w0 + (uint32_t)sp[6] * w1 + (uint32_t)sp[10] * w2);
            out3[x] = finish_q15_horiz_u8((uint32_t)sp[3] * w0 + (uint32_t)sp[7] * w1 + (uint32_t)sp[11] * w2);
        }
        return;
    }
    if (fixed_taps == 4) {
        for (size_t x = 0; x < dst_width; ++x) {
            const uint16_t *sp = src_packed4 + (size_t)first_offsets[x] * 4u;
            const uint32_t w0 = (uint32_t)weights[x * 4u];
            const uint32_t w1 = (uint32_t)weights[x * 4u + 1u];
            const uint32_t w2 = (uint32_t)weights[x * 4u + 2u];
            const uint32_t w3 = (uint32_t)weights[x * 4u + 3u];
            out0[x] = finish_q15_horiz_u8((uint32_t)sp[0] * w0 + (uint32_t)sp[4] * w1 + (uint32_t)sp[8] * w2 + (uint32_t)sp[12] * w3);
            out1[x] = finish_q15_horiz_u8((uint32_t)sp[1] * w0 + (uint32_t)sp[5] * w1 + (uint32_t)sp[9] * w2 + (uint32_t)sp[13] * w3);
            out2[x] = finish_q15_horiz_u8((uint32_t)sp[2] * w0 + (uint32_t)sp[6] * w1 + (uint32_t)sp[10] * w2 + (uint32_t)sp[14] * w3);
            out3[x] = finish_q15_horiz_u8((uint32_t)sp[3] * w0 + (uint32_t)sp[7] * w1 + (uint32_t)sp[11] * w2 + (uint32_t)sp[15] * w3);
        }
        return;
    }
    for (size_t x = 0; x < dst_width; ++x) {
        const uint16_t *sp = src_packed4 + (size_t)first_offsets[x] * 4u;
        const uint16_t *wp = weights + x * fixed_taps;
        uint32_t a0 = 0, a1 = 0, a2 = 0, a3 = 0;
        for (size_t t = 0; t < fixed_taps; ++t) {
            uint32_t w = (uint32_t)wp[t];
            a0 += (uint32_t)sp[4u * t] * w;
            a1 += (uint32_t)sp[4u * t + 1u] * w;
            a2 += (uint32_t)sp[4u * t + 2u] * w;
            a3 += (uint32_t)sp[4u * t + 3u] * w;
        }
        out0[x] = finish_q15_horiz_u8(a0);
        out1[x] = finish_q15_horiz_u8(a1);
        out2[x] = finish_q15_horiz_u8(a2);
        out3[x] = finish_q15_horiz_u8(a3);
    }
#endif
}

#if KINDLE_HAS_NEON
static inline uint8_t neon_min_u8x16(uint8x16_t v) {
    uint8x8_t m8 = vmin_u8(vget_low_u8(v), vget_high_u8(v));
    uint8x8_t m4 = vpmin_u8(m8, m8);
    uint8x8_t m2 = vpmin_u8(m4, m4);
    uint8x8_t m1 = vpmin_u8(m2, m2);
    return vget_lane_u8(m1, 0);
}
#endif

size_t kindle_neon_find_first_below(const uint8_t *row, size_t len, uint8_t threshold) {
    size_t x = 0;
#if KINDLE_HAS_NEON
    /* 64-byte vminq_u8 reduction avoids NEON->ARM lane transfers on white runs. */
    for (; len - x >= 64; x += 64) {
        uint8x16_t v0 = vld1q_u8(row + x);
        uint8x16_t v1 = vld1q_u8(row + x + 16);
        uint8x16_t v2 = vld1q_u8(row + x + 32);
        uint8x16_t v3 = vld1q_u8(row + x + 48);
        uint8x16_t m = vminq_u8(vminq_u8(v0, v1), vminq_u8(v2, v3));
        if (neon_min_u8x16(m) < threshold) {
            for (size_t i = 0; i < 64; ++i) {
                if (row[x + i] < threshold) return x + i;
            }
        }
    }
    for (; len - x >= 16; x += 16) {
        if (neon_min_u8x16(vld1q_u8(row + x)) < threshold) {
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
    while (x >= 64) {
        size_t base = x - 64;
        uint8x16_t v0 = vld1q_u8(row + base);
        uint8x16_t v1 = vld1q_u8(row + base + 16);
        uint8x16_t v2 = vld1q_u8(row + base + 32);
        uint8x16_t v3 = vld1q_u8(row + base + 48);
        uint8x16_t m = vminq_u8(vminq_u8(v0, v1), vminq_u8(v2, v3));
        if (neon_min_u8x16(m) < threshold) {
            for (size_t i = 64; i > 0; --i) {
                if (row[base + i - 1] < threshold) return base + i - 1;
            }
        }
        x = base;
    }
    while (x >= 16) {
        size_t base = x - 16;
        if (neon_min_u8x16(vld1q_u8(row + base)) < threshold) {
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

void kindle_neon_quantize_row_in_place(uint8_t *restrict row, size_t len,
                                       const uint8_t thresh16[16]) {
    size_t x = 0;
#if KINDLE_HAS_NEON
    const uint8x16_t thresh = vld1q_u8(thresh16);
    const uint8x16_t c17 = vdupq_n_u8(17);
    for (; len - x >= 16; x += 16) {
        uint8x16_t v = vld1q_u8(row + x);
        uint8x16_t hi = vshrq_n_u8(v, 4);
        uint8x16_t hi17 = vorrq_u8(vshlq_n_u8(hi, 4), hi);
        uint8x16_t under = vcltq_u8(v, hi17); /* 0xFF when v < hi17 */
        uint8x16_t q = vaddq_u8(hi, under);   /* hi - (v < hi17) */
        uint8x16_t r = vaddq_u8(vsubq_u8(v, hi17), vandq_u8(under, c17));
        uint8x16_t inc = vcgeq_u8(r, thresh); /* 0xFF when r >= thresh */
        uint8x16_t lvl = vsubq_u8(q, inc);    /* q + (r >= thresh) */
        vst1q_u8(row + x, vorrq_u8(vshlq_n_u8(lvl, 4), lvl));
    }
#endif
    for (; x < len; ++x) {
        uint8_t v = row[x];
        uint8_t hi = (uint8_t)(v >> 4);
        uint8_t hi17 = (uint8_t)((hi << 4) | hi);
        uint8_t under = (uint8_t)(v < hi17);
        uint8_t q = (uint8_t)(hi - under);
        uint8_t r = (uint8_t)(v - hi17 + under * 17u);
        uint8_t lvl = (uint8_t)(q + (r >= thresh16[x & 15u]));
        row[x] = (uint8_t)((lvl << 4) | lvl);
    }
}

uint32_t kindle_neon_quantize_row_with_thresholds(const uint8_t *restrict src,
                                                  uint8_t *restrict dst,
                                                  size_t len,
                                                  const uint8_t thresh16[16],
                                                  uint8_t dark_cutoff) {
    uint32_t dark = 0;
    size_t x = 0;
#if KINDLE_HAS_NEON
    const uint8x16_t thresh = vld1q_u8(thresh16);
    const uint8x16_t c17 = vdupq_n_u8(17);
    const uint8x16_t cutoff = vdupq_n_u8(dark_cutoff);
    /* Accumulate dark counts in 16 x u8 lanes up to 255 chunks (4080 pixels)
     * before widening so the inner loop performs no horizontal reductions. */
    while (len - x >= 16) {
        size_t chunks = (len - x) / 16u;
        if (chunks > 255u) chunks = 255u;
        uint8x16_t lane_dark = vdupq_n_u8(0);
        for (size_t c = 0; c < chunks; ++c, x += 16) {
            uint8x16_t v = vld1q_u8(src + x);
            uint8x16_t hi = vshrq_n_u8(v, 4);
            uint8x16_t hi17 = vorrq_u8(vshlq_n_u8(hi, 4), hi);
            uint8x16_t under = vcltq_u8(v, hi17); /* 0xFF when v < hi17 */
            uint8x16_t q = vaddq_u8(hi, under);   /* hi - (v < hi17) */
            uint8x16_t r = vaddq_u8(vsubq_u8(v, hi17), vandq_u8(under, c17));
            uint8x16_t inc = vcgeq_u8(r, thresh); /* 0xFF when r >= thresh */
            uint8x16_t lvl = vsubq_u8(q, inc);    /* q + (r >= thresh) */
            vst1q_u8(dst + x, vorrq_u8(vshlq_n_u8(lvl, 4), lvl));
            /* vcleq_u8 yields 0xFF (-1 in u8) when lvl <= cutoff; subtracting adds 1. */
            lane_dark = vsubq_u8(lane_dark, vcleq_u8(lvl, cutoff));
        }
        uint16x8_t sum16 = vpaddlq_u8(lane_dark);
        uint32x4_t sum32 = vpaddlq_u16(sum16);
        uint64x2_t sum64 = vpaddlq_u32(sum32);
        dark += (uint32_t)(vgetq_lane_u64(sum64, 0) + vgetq_lane_u64(sum64, 1));
    }
#endif
    for (; x < len; ++x) {
        uint8_t v = src[x];
        uint8_t hi = (uint8_t)(v >> 4);
        uint8_t hi17 = (uint8_t)((hi << 4) | hi);
        uint8_t under = (uint8_t)(v < hi17);
        uint8_t q = (uint8_t)(hi - under);
        uint8_t r = (uint8_t)(v - hi17 + under * 17u);
        uint8_t lvl = (uint8_t)(q + (r >= thresh16[x & 15u]));
        dst[x] = (uint8_t)((lvl << 4) | lvl);
        dark += (uint32_t)(lvl <= dark_cutoff);
    }
    return dark;
}

static inline int32_t quantize_fs_q8_c(int32_t value) {
    int32_t v = value + 2176;
    if (v <= 0) return 0;
    if (v >= 65280) return 255;
    uint32_t u = (uint32_t)v >> 8;
    uint32_t hi = u >> 4;
    uint32_t hi17 = (hi << 4) | hi;
    uint32_t lvl = hi - (uint32_t)(u < hi17);
    return (int32_t)((lvl << 4) | lvl);
}

void kindle_neon_floyd_steinberg_q8_span(uint8_t *restrict row_seg,
                                         const int16_t *restrict cur_seg,
                                         int16_t *restrict next_seg,
                                         size_t len, int reverse,
                                         int32_t state[3]) {
    int32_t carry = state[0];
    int32_t n0 = state[1];
    int32_t n1 = state[2];
    if (!reverse) {
        for (size_t x = 0; x < len; ++x) {
            int32_t value = ((int32_t)row_seg[x] << 8) + (int32_t)cur_seg[x] + carry;
            int32_t q = quantize_fs_q8_c(value);
            row_seg[x] = (uint8_t)q;
            int32_t error = value - (q << 8);
            int32_t bias = (error >> 31) & 15;
            int32_t right = (((error << 3) - error) + bias) >> 4;
            int32_t lower_left = (((error << 1) + error) + bias) >> 4;
            int32_t lower = (((error << 2) + error) + bias) >> 4;
            int32_t lower_right = error - right - lower_left - lower;
            carry = right;
            next_seg[x] = (int16_t)(n0 + lower_left);
            n0 = n1 + lower;
            n1 = lower_right;
        }
    } else {
        for (size_t x = len; x > 0; ) {
            --x;
            int32_t value = ((int32_t)row_seg[x] << 8) + (int32_t)cur_seg[x] + carry;
            int32_t q = quantize_fs_q8_c(value);
            row_seg[x] = (uint8_t)q;
            int32_t error = value - (q << 8);
            int32_t bias = (error >> 31) & 15;
            int32_t right = (((error << 3) - error) + bias) >> 4;
            int32_t lower_left = (((error << 1) + error) + bias) >> 4;
            int32_t lower = (((error << 2) + error) + bias) >> 4;
            int32_t lower_right = error - right - lower_left - lower;
            carry = right;
            next_seg[x] = (int16_t)(n0 + lower_left);
            n0 = n1 + lower;
            n1 = lower_right;
        }
    }
    state[0] = carry;
    state[1] = n0;
    state[2] = n1;
}

void kindle_neon_floyd_steinberg_q8_rows(uint8_t *restrict pixels, size_t width, size_t height,
                                         size_t start_row,
                                         int16_t *restrict cur_err, int16_t *restrict next_err) {
    if (width == 0 || height == 0) return;
    int16_t *cur = cur_err;
    int16_t *nxt = next_err;
    for (size_t dy = 0; dy < height; ++dy) {
        uint8_t *row = pixels + dy * width;
        const int16_t *cur_mid = cur + 1;
        int32_t state[3] = {0, 0, 0};
        if (((start_row + dy) & 1u) == 0u) {
            kindle_neon_floyd_steinberg_q8_span(row, cur_mid, nxt, width, 0, state);
            nxt[width] = (int16_t)state[1];
            nxt[width + 1] = (int16_t)state[2];
        } else {
            kindle_neon_floyd_steinberg_q8_span(row, cur_mid, nxt + 2, width, 1, state);
            nxt[1] = (int16_t)state[1];
            nxt[0] = (int16_t)state[2];
        }
        int16_t *tmp = cur;
        cur = nxt;
        nxt = tmp;
    }
}

void kindle_neon_blend_gray8_slice(uint8_t *restrict dst, size_t len,
                                   uint8_t inverse_alpha, uint8_t src_red) {
    size_t i = 0;
#if defined(__ARM_NEON)
    const uint8x8_t v_inv = vdup_n_u8(inverse_alpha);
    const uint8x16_t v_red16 = vdupq_n_u8(src_red);
    const uint8x8_t v_red8 = vdup_n_u8(src_red);
    const uint16x8_t v_one = vdupq_n_u16(1);
    for (; i + 16 <= len; i += 16) {
        uint8x16_t d = vld1q_u8(dst + i);
        uint16x8_t lo = vmull_u8(vget_low_u8(d), v_inv);
        uint16x8_t hi = vmull_u8(vget_high_u8(d), v_inv);
        /* Bit-exact t / 255 = (t + 1 + (t >> 8)) >> 8 for all 0 <= t <= 65025. */
        lo = vsraq_n_u16(vaddq_u16(lo, v_one), lo, 8);
        hi = vsraq_n_u16(vaddq_u16(hi, v_one), hi, 8);
        uint8x16_t scaled = vcombine_u8(vshrn_n_u16(lo, 8), vshrn_n_u16(hi, 8));
        vst1q_u8(dst + i, vaddq_u8(scaled, v_red16));
    }
    if (i + 8 <= len) {
        uint8x8_t d = vld1_u8(dst + i);
        uint16x8_t prod = vmull_u8(d, v_inv);
        prod = vsraq_n_u16(vaddq_u16(prod, v_one), prod, 8);
        uint8x8_t scaled = vshrn_n_u16(prod, 8);
        vst1_u8(dst + i, vadd_u8(scaled, v_red8));
        i += 8;
    }
#endif
    for (; i < len; ++i) {
        uint32_t t = (uint32_t)dst[i] * (uint32_t)inverse_alpha;
        dst[i] = (uint8_t)(((t + 1u + (t >> 8)) >> 8) + (uint32_t)src_red);
    }
}

void kindle_neon_bayer4_threshold_gray8(uint8_t *restrict out, const uint8_t *restrict src,
                                        size_t len, const uint8_t thresh4[4]) {
    size_t i = 0;
#if KINDLE_HAS_NEON
    uint8_t t16_buf[16];
    for (size_t k = 0; k < 16; ++k) {
        t16_buf[k] = thresh4[k & 3u];
    }
    const uint8x16_t t16 = vld1q_u8(t16_buf);
    for (; i + 16 <= len; i += 16) {
        uint8x16_t v = vld1q_u8(src + i);
        vst1q_u8(out + i, vcgtq_u8(v, t16));
    }
#endif
    for (; i < len; ++i) {
        out[i] = src[i] > thresh4[i & 3u] ? 255u : 0u;
    }
}

void kindle_neon_bayer4_threshold_rgb8(uint8_t *restrict out, const uint8_t *restrict src,
                                       size_t len, const uint8_t thresh4[4]) {
    size_t i = 0;
#if KINDLE_HAS_NEON
    uint8_t t16_buf[16];
    for (size_t k = 0; k < 16; ++k) {
        t16_buf[k] = thresh4[k & 3u];
    }
    const uint8x16_t t16 = vld1q_u8(t16_buf);
    for (; i + 16 <= len; i += 16) {
        uint8x16_t mask = vcgtq_u8(vld1q_u8(src + i), t16);
        uint8x16x3_t rgb = {{mask, mask, mask}};
        vst3q_u8(out + 3 * i, rgb);
    }
#endif
    for (; i < len; ++i) {
        uint8_t m = src[i] > thresh4[i & 3u] ? 255u : 0u;
        out[3 * i] = m;
        out[3 * i + 1] = m;
        out[3 * i + 2] = m;
    }
}

void kindle_neon_preencode_row_0(uint8_t *restrict dst, const uint8_t *restrict src,
                                 size_t len, int invert_y8) {
    if (!invert_y8) {
        if (len > 0) {
            memcpy(dst, src, len);
        }
        return;
    }
    size_t i = 0;
#if KINDLE_HAS_NEON
    for (; i + 16 <= len; i += 16) {
        vst1q_u8(dst + i, vmvnq_u8(vld1q_u8(src + i)));
    }
    if (i + 8 <= len) {
        vst1_u8(dst + i, vmvn_u8(vld1_u8(src + i)));
        i += 8;
    }
#endif
    for (; i < len; ++i) {
        dst[i] = (uint8_t)(~src[i]);
    }
}

void kindle_neon_preencode_row_180(uint8_t *restrict dst, const uint8_t *restrict src,
                                   size_t len, int invert_y8) {
    size_t i = 0;
#if KINDLE_HAS_NEON
    if (invert_y8) {
        for (; i + 16 <= len; i += 16) {
            uint8x16_t v = vld1q_u8(src + len - 16 - i);
            uint8x16_t rev64 = vrev64q_u8(v);
            uint8x16_t rev16 = vcombine_u8(vget_high_u8(rev64), vget_low_u8(rev64));
            vst1q_u8(dst + i, vmvnq_u8(rev16));
        }
        if (i + 8 <= len) {
            uint8x8_t v = vld1_u8(src + len - 8 - i);
            vst1_u8(dst + i, vmvn_u8(vrev64_u8(v)));
            i += 8;
        }
    } else {
        for (; i + 16 <= len; i += 16) {
            uint8x16_t v = vld1q_u8(src + len - 16 - i);
            uint8x16_t rev64 = vrev64q_u8(v);
            uint8x16_t rev16 = vcombine_u8(vget_high_u8(rev64), vget_low_u8(rev64));
            vst1q_u8(dst + i, rev16);
        }
        if (i + 8 <= len) {
            uint8x8_t v = vld1_u8(src + len - 8 - i);
            vst1_u8(dst + i, vrev64_u8(v));
            i += 8;
        }
    }
#endif
    if (invert_y8) {
        for (; i < len; ++i) {
            dst[i] = (uint8_t)(~src[len - 1 - i]);
        }
    } else {
        for (; i < len; ++i) {
            dst[i] = src[len - 1 - i];
        }
    }
}
