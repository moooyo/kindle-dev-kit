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

void kindle_neon_vert_q15_to_q7_strided(uint16_t *restrict out, const uint8_t *restrict src,
                                        size_t width, size_t stride,
                                        const uint16_t *restrict weights, size_t taps) {
    if (taps == 0) {
        for (size_t x = 0; x < width; ++x) out[x] = 0;
        return;
    }
    size_t x = 0;
#if KINDLE_HAS_NEON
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
    if (fixed_taps == 2) {
        for (size_t x = 0; x < dst_width; ++x) {
            const uint16_t *sp = src_packed4 + (size_t)first_offsets[x] * 4u;
            const uint16_t *wp = weights + x * 2u;
            uint32x4_t acc = vmull_n_u16(vld1_u16(sp), wp[0]);
            acc = vmlal_n_u16(acc, vld1_u16(sp + 4), wp[1]);
            store_q15_horiz_4(acc, out0, out1, out2, out3, x);
        }
        return;
    }
    if (fixed_taps == 3) {
        for (size_t x = 0; x < dst_width; ++x) {
            const uint16_t *sp = src_packed4 + (size_t)first_offsets[x] * 4u;
            const uint16_t *wp = weights + x * 3u;
            uint32x4_t acc = vmull_n_u16(vld1_u16(sp), wp[0]);
            acc = vmlal_n_u16(acc, vld1_u16(sp + 4), wp[1]);
            acc = vmlal_n_u16(acc, vld1_u16(sp + 8), wp[2]);
            store_q15_horiz_4(acc, out0, out1, out2, out3, x);
        }
        return;
    }
    if (fixed_taps == 4) {
        for (size_t x = 0; x < dst_width; ++x) {
            const uint16_t *sp = src_packed4 + (size_t)first_offsets[x] * 4u;
            const uint16_t *wp = weights + x * 4u;
            uint32x4_t acc = vmull_n_u16(vld1_u16(sp), wp[0]);
            acc = vmlal_n_u16(acc, vld1_u16(sp + 4), wp[1]);
            acc = vmlal_n_u16(acc, vld1_u16(sp + 8), wp[2]);
            acc = vmlal_n_u16(acc, vld1_u16(sp + 12), wp[3]);
            store_q15_horiz_4(acc, out0, out1, out2, out3, x);
        }
        return;
    }
    for (size_t x = 0; x < dst_width; ++x) {
        const uint16_t *sp = src_packed4 + (size_t)first_offsets[x] * 4u;
        const uint16_t *wp = weights + x * fixed_taps;
        uint32x4_t acc = vmull_n_u16(vld1_u16(sp), wp[0]);
        for (size_t t = 1; t < fixed_taps; ++t) {
            acc = vmlal_n_u16(acc, vld1_u16(sp + 4u * t), wp[t]);
        }
        store_q15_horiz_4(acc, out0, out1, out2, out3, x);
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
