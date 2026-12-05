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

/* Find first index in `0..len` where `row[i] < threshold`, or `len` if none. */
size_t kindle_neon_find_first_below(const uint8_t *row, size_t len, uint8_t threshold);

/* Find last index in `0..len` where `row[i] < threshold`, or `len` if none. */
size_t kindle_neon_find_last_below(const uint8_t *row, size_t len, uint8_t threshold);

/* Expand `count` Gray8 pixels to packed RGB8 (`3 * count` bytes). */
void kindle_neon_gray8_to_rgb8(uint8_t *out, const uint8_t *src, size_t count);

#ifdef __cplusplus
}
#endif

#endif /* KINDLE_IMAGING_NEON_H */
