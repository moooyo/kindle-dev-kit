/* Optional ARMv7 NEON imaging kernels with bit-identical portable C11 scalar
 * fallback when compiled without `__ARM_NEON`.
 */
#ifndef KINDLE_IMAGING_NEON_H
#define KINDLE_IMAGING_NEON_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* Bit-exact Rec.709 reader RGB8 -> Gray8: `(54*R + 183*G + 19*B + 128) >> 8`. */
void kindle_neon_rgb8_luma_rec709(uint8_t *out, const uint8_t *src, size_t count);

/* Bit-exact Rec.709 reader RGBA8 -> white-composited Gray8:
 * `luma = (54*R + 183*G + 19*B + 128) >> 8`,
 * `out  = (luma * A + 255 * (255 - A) + 127) / 255`.
 */
void kindle_neon_rgba8_luma_rec709_on_white(uint8_t *out, const uint8_t *src, size_t count);

/* Bit-exact LumaA8 -> white-composited Gray8:
 * `out = (Y * A + 255 * (255 - A) + 127) / 255`.
 */
void kindle_neon_lumaa8_on_white(uint8_t *out, const uint8_t *src, size_t count);

/* Bit-exact `image` 0.25 RGB8 -> Gray8: `(2126*R + 7152*G + 722*B) / 10000`. */
void kindle_neon_rgb8_luma_exact(uint8_t *out, const uint8_t *src, size_t count);

/* Strided f32 vertical row accumulation (`out[x] += sum_t src[t*stride + x] * weights[t]`). */
void kindle_neon_weighted_rows_f32(float *out, const uint8_t *src,
                                   size_t width, size_t stride,
                                   const float *weights, size_t taps);

/* Strided f32 vertical row initialization (no prior zero-fill of `out` required). */
void kindle_neon_weighted_rows_init_f32(float *out, const uint8_t *src,
                                        size_t width, size_t stride,
                                        const float *weights, size_t taps);

/* Fixed-point Q8 (`sum(weights) == 256`) strided vertical accumulation into `u16`. */
void kindle_neon_vert_q8_strided(uint16_t *out, const uint8_t *src,
                                 size_t width, size_t stride,
                                 const uint16_t *weights, size_t taps);

/* Fixed-point Q15 (`sum(weights) == 32768`) strided vertical accumulation rounded
 * to Q7 `u16`: `((sum_t src[t*stride + x] * weights[t] + 128) >> 8)`.
 * Bit-identical to `kindle_imaging::triangle_q15` vertical resampling.
 */
void kindle_neon_vert_q15_to_q7_strided(uint16_t *out, const uint8_t *src,
                                        size_t width, size_t stride,
                                        const uint16_t *weights, size_t taps);

/* Interleave 4 rows of `width` `u16` samples into contiguous 4-row tuples
 * (`dst_packed4[4*x + r] = r_row[x]`) for cache-friendly SIMD horizontal filtering.
 */
void kindle_neon_pack4_u16(uint16_t *dst_packed4,
                           const uint16_t *r0, const uint16_t *r1,
                           const uint16_t *r2, const uint16_t *r3,
                           size_t width);

/* 4-row parallel fixed-tap Q15 horizontal filter reading interleaved Q7 tuples
 * produced by `kindle_neon_pack4_u16` and emitting 4 output Gray8 rows:
 * `out_r[x] = clamp_u8((sum_{t=0..fixed_taps} src_packed4[4*(first_offsets[x]+t)+r]
 *                       * weights[fixed_taps*x + t] + (1<<21)) >> 22)`.
 */
void kindle_neon_horiz_q15_4rows(uint8_t *out0, uint8_t *out1,
                                 uint8_t *out2, uint8_t *out3,
                                 const uint16_t *src_packed4,
                                 size_t dst_width,
                                 const uint32_t *first_offsets,
                                 const uint16_t *weights,
                                 size_t fixed_taps);

/* Find first index in `0..len` where `row[i] < threshold`, or `len` if none. */
size_t kindle_neon_find_first_below(const uint8_t *row, size_t len, uint8_t threshold);

/* Find last index in `0..len` where `row[i] < threshold`, or `len` if none. */
size_t kindle_neon_find_last_below(const uint8_t *row, size_t len, uint8_t threshold);

/* Expand `count` Gray8 pixels to packed RGB8 (`3 * count` bytes). */
void kindle_neon_gray8_to_rgb8(uint8_t *out, const uint8_t *src, size_t count);

/* In-place 16-level E-ink row quantization using a 16-lane threshold vector
 * (matching `kindle_imaging::spatial_dither::BAYER8_TABLES` / `OFF_TABLE`
 * bit-for-bit).
 */
void kindle_neon_quantize_row_in_place(uint8_t *row, size_t len, const uint8_t thresh16[16]);

/* Out-of-place 16-level E-ink row quantization from `src` into `dst` using a
 * 16-lane threshold vector (matching
 * `kindle_imaging::spatial_dither::quantize_row_with_thresholds` bit-for-bit).
 * Returns the count of dark pixels whose quantized 4-bit level satisfies
 * `lvl <= dark_cutoff` (e.g. `dark_cutoff = 4` for tone `<= 68`).
 */
uint32_t kindle_neon_quantize_row_with_thresholds(const uint8_t *src, uint8_t *dst,
                                                  size_t len, const uint8_t thresh16[16],
                                                  uint8_t dark_cutoff);

/* In-place serpentine Q8 16-level Floyd-Steinberg error diffusion matching
 * `kindle_imaging::spatial_dither::SpatialDither::FloydSteinberg` bit-for-bit.
 * `row_buf_a` and `row_buf_b` must each hold at least `width + 2` `int16_t`
 * entries; `row_buf_a` is zero-initialized internally for `y == 0` when
 * `start_row == 0`.
 */
void kindle_neon_floyd_steinberg_q8_rows(uint8_t *pixels, size_t width, size_t height,
                                         size_t start_row,
                                         int16_t *cur_err, int16_t *next_err);

/* Process a contiguous span of `len` pixels within one serpentine Floyd-Steinberg
 * row, carrying `(carry, n0, n1)` in `state[3]` so callers can check cooperative
 * cancellation every `WORK_BLOCK` pixels on wide images without overhead.
 */
void kindle_neon_floyd_steinberg_q8_span(uint8_t *row_seg, const int16_t *cur_seg,
                                         int16_t *next_seg, size_t len, int reverse,
                                         int32_t state[3]);

/* In-place premultiplied Gray8 alpha blend matching Slint `Gray8Pixel::blend_slice`:
 * `dst[i] = (uint8_t)(((uint16_t)dst[i] * inverse_alpha) / 255) + src_red`
 * using the bit-exact division-free identity `t / 255 == (t + 1 + (t >> 8)) >> 8`.
 */
void kindle_neon_blend_gray8_slice(uint8_t *dst, size_t len,
                                   uint8_t inverse_alpha, uint8_t src_red);

/* Fast-mode 4-phase binary Bayer thresholding:
 * `out[i] = src[i] > thresh4[i & 3] ? 255 : 0`.
 */
void kindle_neon_bayer4_threshold_gray8(uint8_t *out, const uint8_t *src,
                                        size_t len, const uint8_t thresh4[4]);

/* Fast-mode 4-phase binary Bayer thresholding directly into packed RGB8
 * (`3 * len` bytes): `out[3*i..3*i+3] = src[i] > thresh4[i & 3] ? 255 : 0`.
 */
void kindle_neon_bayer4_threshold_rgb8(uint8_t *out, const uint8_t *src,
                                       size_t len, const uint8_t thresh4[4]);

/* Native framebuffer row pre-encoding for 0-degree rotation with optional
 * `Y8INV` bitwise polarity inversion (`invert_y8 != 0`).
 */
void kindle_neon_preencode_row_0(uint8_t *dst, const uint8_t *src,
                                 size_t len, int invert_y8);

/* Native framebuffer row pre-encoding for 180-degree rotation (horizontal
 * reversal + optional `Y8INV` bitwise polarity inversion).
 */
void kindle_neon_preencode_row_180(uint8_t *dst, const uint8_t *src,
                                   size_t len, int invert_y8);

#ifdef __cplusplus
}
#endif

#endif /* KINDLE_IMAGING_NEON_H */
