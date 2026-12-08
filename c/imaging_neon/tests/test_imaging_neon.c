#include "../kindle_imaging_neon.h"

#include <assert.h>
#include <math.h>
#include <stdio.h>
#include <string.h>

int main(void) {
    /* 1. RGB8 -> Rec.709 & exact image luma */
    uint8_t rgb[3 * 23];
    uint8_t out_rec[23], out_exact[23];
    for (size_t i = 0; i < 23; ++i) {
        rgb[3 * i] = (uint8_t)((i * 37) & 0xff);
        rgb[3 * i + 1] = (uint8_t)((i * 73 + 11) & 0xff);
        rgb[3 * i + 2] = (uint8_t)((i * 19 + 200) & 0xff);
    }
    kindle_neon_rgb8_luma_rec709(out_rec, rgb, 23);
    kindle_neon_rgb8_luma_exact(out_exact, rgb, 23);
    for (size_t i = 0; i < 23; ++i) {
        uint8_t r = rgb[3 * i], g = rgb[3 * i + 1], b = rgb[3 * i + 2];
        assert(out_rec[i] == (uint8_t)((54u * r + 183u * g + 19u * b + 128u) >> 8));
        assert(out_exact[i] == (uint8_t)((2126u * r + 7152u * g + 722u * b) / 10000u));
    }

    /* 1b. RGBA8 & LumaA8 white-composited parity across all (luma, alpha) edge values */
    uint8_t rgba[4 * 35], lumaa[2 * 35], out_rgba[35], out_lumaa[35];
    for (size_t i = 0; i < 35; ++i) {
        uint8_t r = (uint8_t)((i * 59) & 0xff);
        uint8_t g = (uint8_t)((i * 97 + 13) & 0xff);
        uint8_t b = (uint8_t)((i * 29 + 191) & 0xff);
        uint8_t a = (i == 0) ? 0u : (i == 1 ? 255u : (uint8_t)((i * 41 + 7) & 0xff));
        rgba[4 * i] = r;
        rgba[4 * i + 1] = g;
        rgba[4 * i + 2] = b;
        rgba[4 * i + 3] = a;
        lumaa[2 * i] = r;
        lumaa[2 * i + 1] = a;
    }
    kindle_neon_rgba8_luma_rec709_on_white(out_rgba, rgba, 35);
    kindle_neon_lumaa8_on_white(out_lumaa, lumaa, 35);
    for (size_t i = 0; i < 35; ++i) {
        uint8_t r = rgba[4 * i], g = rgba[4 * i + 1], b = rgba[4 * i + 2], a = rgba[4 * i + 3];
        uint32_t luma = (54u * r + 183u * g + 19u * b + 128u) >> 8;
        uint32_t exp_rgba = (luma * a + 255u * (255u - a) + 127u) / 255u;
        uint32_t exp_ya = ((uint32_t)r * a + 255u * (255u - a) + 127u) / 255u;
        assert(out_rgba[i] == (uint8_t)exp_rgba);
        assert(out_lumaa[i] == (uint8_t)exp_ya);
    }

    /* 2. Weighted f32 rows + Q8 vertical strided */
    uint8_t rows[3 * 20];
    for (size_t i = 0; i < sizeof(rows); ++i) rows[i] = (uint8_t)((i * 17) & 0xff);
    float fweights[3] = {0.25f, 0.5f, 0.25f};
    float f_init[20], f_acc[20];
    memset(f_acc, 0, sizeof(f_acc));
    kindle_neon_weighted_rows_init_f32(f_init, rows, 20, 20, fweights, 3);
    kindle_neon_weighted_rows_f32(f_acc, rows, 20, 20, fweights, 3);
    for (size_t x = 0; x < 20; ++x) {
        float exp = rows[x] * 0.25f + rows[20 + x] * 0.5f + rows[40 + x] * 0.25f;
        assert(fabsf(f_init[x] - exp) < 1e-4f);
        assert(fabsf(f_acc[x] - exp) < 1e-4f);
    }

    uint16_t q8w[3] = {64, 128, 64};
    uint16_t q8out[20];
    kindle_neon_vert_q8_strided(q8out, rows, 20, 20, q8w, 3);
    for (size_t x = 0; x < 20; ++x) {
        uint16_t exp = (uint16_t)(rows[x] * 64u + rows[20 + x] * 128u + rows[40 + x] * 64u);
        assert(q8out[x] == exp);
    }

    /* 2b. Q15->Q7 vertical + pack4 + 4-row parallel horizontal Q15 filter */
    uint16_t q15w[3] = {8192, 16384, 8192};
    uint16_t vr0[20], vr1[20], vr2[20], vr3[20];
    kindle_neon_vert_q15_to_q7_strided(vr0, rows, 20, 20, q15w, 3);
    for (size_t x = 0; x < 20; ++x) {
        uint32_t sum = (uint32_t)rows[x] * 8192u + (uint32_t)rows[20 + x] * 16384u +
                       (uint32_t)rows[40 + x] * 8192u;
        assert(vr0[x] == (uint16_t)((sum + 128u) >> 8));
        vr1[x] = (uint16_t)((x * 131u) & 0x7fffu);
        vr2[x] = (uint16_t)((255u - (x * 7u)) << 7);
        vr3[x] = (uint16_t)(255u << 7);
    }
    uint16_t packed4[4 * 20];
    kindle_neon_pack4_u16(packed4, vr0, vr1, vr2, vr3, 20);
    for (size_t x = 0; x < 20; ++x) {
        assert(packed4[4 * x] == vr0[x]);
        assert(packed4[4 * x + 1] == vr1[x]);
        assert(packed4[4 * x + 2] == vr2[x]);
        assert(packed4[4 * x + 3] == vr3[x]);
    }
    for (size_t k = 2; k <= 4; ++k) {
        uint32_t firsts[15];
        uint16_t hweights[15 * 4];
        for (size_t x = 0; x < 15; ++x) {
            firsts[x] = (uint32_t)(x % (20 - k));
            uint32_t rem = 32768u;
            for (size_t t = 0; t + 1 < k; ++t) {
                uint16_t w = (uint16_t)(32768u / k);
                hweights[x * k + t] = w;
                rem -= w;
            }
            hweights[x * k + (k - 1)] = (uint16_t)rem;
        }
        uint8_t o0[15], o1[15], o2[15], o3[15];
        kindle_neon_horiz_q15_4rows(o0, o1, o2, o3, packed4, 15, firsts, hweights, k);
        const uint16_t *vrs[4] = {vr0, vr1, vr2, vr3};
        uint8_t *outs[4] = {o0, o1, o2, o3};
        for (size_t x = 0; x < 15; ++x) {
            for (size_t r = 0; r < 4; ++r) {
                uint32_t acc = 0;
                for (size_t t = 0; t < k; ++t) {
                    acc += (uint32_t)vrs[r][firsts[x] + t] * (uint32_t)hweights[x * k + t];
                }
                uint32_t expected = (acc + (1u << 21)) >> 22;
                if (expected > 255u) expected = 255u;
                assert(outs[r][x] == (uint8_t)expected);
            }
            /* vr3 is constant 255<<7 and weights sum to 32768 => exact 255 */
            assert(o3[x] == 255);
        }
    }

    /* 3. Margin scanner & gray8->rgb8 (short, 64-byte boundaries, and edge thresholds) */
    uint8_t line[37];
    memset(line, 250, sizeof(line));
    assert(kindle_neon_find_first_below(line, 37, 240) == 37);
    assert(kindle_neon_find_last_below(line, 37, 240) == 37);
    line[5] = 100;
    line[31] = 120;
    assert(kindle_neon_find_first_below(line, 37, 240) == 5);
    assert(kindle_neon_find_last_below(line, 37, 240) == 31);
    {
        uint8_t wide[259];
        memset(wide, 250, sizeof(wide));
        assert(kindle_neon_find_first_below(wide, sizeof(wide), 240) == sizeof(wide));
        assert(kindle_neon_find_last_below(wide, sizeof(wide), 240) == sizeof(wide));
        assert(kindle_neon_find_first_below(wide, sizeof(wide), 0) == sizeof(wide));
        assert(kindle_neon_find_last_below(wide, sizeof(wide), 0) == sizeof(wide));
        assert(kindle_neon_find_first_below(wide, sizeof(wide), 255) == 0);
        assert(kindle_neon_find_last_below(wide, sizeof(wide), 255) == sizeof(wide) - 1);
        const size_t probes[] = {0, 15, 16, 63, 64, 65, 127, 128, 191, 192, 255, 258};
        for (size_t p = 0; p < sizeof(probes) / sizeof(probes[0]); ++p) {
            memset(wide, 250, sizeof(wide));
            wide[probes[p]] = 180;
            assert(kindle_neon_find_first_below(wide, sizeof(wide), 240) == probes[p]);
            assert(kindle_neon_find_last_below(wide, sizeof(wide), 240) == probes[p]);
        }
        memset(wide, 250, sizeof(wide));
        wide[63] = 200;
        wide[192] = 100;
        assert(kindle_neon_find_first_below(wide, sizeof(wide), 240) == 63);
        assert(kindle_neon_find_last_below(wide, sizeof(wide), 240) == 192);
        assert(kindle_neon_find_first_below(wide, sizeof(wide), 150) == 192);
        assert(kindle_neon_find_last_below(wide, sizeof(wide), 150) == 192);
    }

    uint8_t expanded[3 * 21];
    kindle_neon_gray8_to_rgb8(expanded, line, 21);
    for (size_t i = 0; i < 21; ++i) {
        assert(expanded[3 * i] == line[i]);
        assert(expanded[3 * i + 1] == line[i]);
        assert(expanded[3 * i + 2] == line[i]);
    }

    /* 4. In-place & out-of-place 16-lane quantizer & Q8 Floyd-Steinberg parity */
    uint8_t qbuf[257];
    uint8_t thresh16[16];
    for (size_t i = 0; i < 16; ++i) thresh16[i] = (uint8_t)(1u + (i % 16u));
    for (size_t i = 0; i < 257; ++i) qbuf[i] = (uint8_t)(i & 0xffu);
    kindle_neon_quantize_row_in_place(qbuf, 257, thresh16);
    for (size_t i = 0; i < 257; ++i) {
        uint8_t v = (uint8_t)(i & 0xffu);
        uint8_t q = (uint8_t)(v / 17u);
        uint8_t r = (uint8_t)(v % 17u);
        uint8_t lvl = (uint8_t)(q + (r >= thresh16[i & 15u] ? 1u : 0u));
        if (lvl > 15u) lvl = 15u;
        assert(qbuf[i] == (uint8_t)(lvl * 17u));
    }
    {
        /* Exceed 255 * 16 = 4080 pixels to exercise outer accumulator flushing + odd tail. */
        enum { QLEN = 4337 };
        uint8_t qsrc[QLEN], qdst[QLEN];
        for (size_t i = 0; i < QLEN; ++i) {
            qsrc[i] = (uint8_t)((i * 37u + 13u) & 0xffu);
        }
        const uint8_t cutoffs[3] = {0u, 4u, 15u};
        for (size_t ci = 0; ci < 3; ++ci) {
            uint8_t cutoff = cutoffs[ci];
            uint32_t dark = kindle_neon_quantize_row_with_thresholds(
                qsrc, qdst, QLEN, thresh16, cutoff);
            uint32_t expected_dark = 0;
            for (size_t i = 0; i < QLEN; ++i) {
                uint8_t v = qsrc[i];
                uint8_t q = (uint8_t)(v / 17u);
                uint8_t r = (uint8_t)(v % 17u);
                uint8_t lvl = (uint8_t)(q + (r >= thresh16[i & 15u] ? 1u : 0u));
                if (lvl > 15u) lvl = 15u;
                assert(qdst[i] == (uint8_t)(lvl * 17u));
                if (lvl <= cutoff) expected_dark += 1u;
            }
            assert(dark == expected_dark);
        }
    }

    uint8_t fs[37 * 9];
    for (size_t i = 0; i < sizeof(fs); ++i) fs[i] = (uint8_t)((i * 59u + 7u) & 0xffu);
    int16_t cur_err[37 + 2], nxt_err[37 + 2];
    memset(cur_err, 0, sizeof(cur_err));
    memset(nxt_err, 0, sizeof(nxt_err));
    kindle_neon_floyd_steinberg_q8_rows(fs, 37, 9, 0, cur_err, nxt_err);
    for (size_t i = 0; i < sizeof(fs); ++i) {
        assert((fs[i] % 17u) == 0u);
    }

    /* 5. Exhaustive Gray8Pixel alpha blend parity (all 65,536 dst x inv_alpha pairs + odd tails) */
    uint8_t blend_buf[257];
    for (unsigned alpha = 0; alpha <= 255u; ++alpha) {
        uint8_t inv = (uint8_t)(255u - alpha);
        uint8_t red = (uint8_t)(alpha / 2u);
        for (size_t i = 0; i < 257; ++i) blend_buf[i] = (uint8_t)(i & 0xffu);
        kindle_neon_blend_gray8_slice(blend_buf, 257, inv, red);
        for (size_t i = 0; i < 257; ++i) {
            uint8_t d = (uint8_t)(i & 0xffu);
            uint8_t exact = (uint8_t)(((unsigned)d * (unsigned)inv / 255u) + (unsigned)red);
            assert(blend_buf[i] == exact);
        }
    }

    /* 11. Fast-mode 4-phase binary Bayer thresholding (Gray8 & RGB8). */
    {
        const uint8_t thresh4[4] = {8, 136, 40, 168};
        uint8_t src_b[53];
        uint8_t out_g[53];
        uint8_t out_rgb[53 * 3];
        for (size_t i = 0; i < 53; ++i) {
            src_b[i] = (uint8_t)((i * 31u + 7u) & 0xffu);
        }
        kindle_neon_bayer4_threshold_gray8(out_g, src_b, 53, thresh4);
        kindle_neon_bayer4_threshold_rgb8(out_rgb, src_b, 53, thresh4);
        for (size_t i = 0; i < 53; ++i) {
            uint8_t expect = src_b[i] > thresh4[i & 3u] ? 255u : 0u;
            assert(out_g[i] == expect);
            assert(out_rgb[3 * i] == expect);
            assert(out_rgb[3 * i + 1] == expect);
            assert(out_rgb[3 * i + 2] == expect);
        }
    }

    /* 12. Native Gray8/Y8INV row pre-encoding parity (0 deg and 180 deg). */
    {
        const size_t lengths[] = {0, 1, 7, 8, 9, 15, 16, 17, 24, 31, 32, 33, 63, 64, 65};
        uint8_t src_p[65];
        uint8_t dst_p[65];
        for (size_t i = 0; i < 65; ++i) {
            src_p[i] = (uint8_t)((i * 37u + 13u) & 0xffu);
        }
        for (size_t li = 0; li < sizeof(lengths) / sizeof(lengths[0]); ++li) {
            size_t len = lengths[li];
            for (int inv = 0; inv <= 1; ++inv) {
                memset(dst_p, 0xA5, sizeof(dst_p));
                kindle_neon_preencode_row_0(dst_p, src_p, len, inv);
                for (size_t i = 0; i < len; ++i) {
                    uint8_t expect = inv ? (uint8_t)(~src_p[i]) : src_p[i];
                    assert(dst_p[i] == expect);
                }

                memset(dst_p, 0xA5, sizeof(dst_p));
                kindle_neon_preencode_row_180(dst_p, src_p, len, inv);
                for (size_t i = 0; i < len; ++i) {
                    uint8_t raw = src_p[len - 1 - i];
                    uint8_t expect = inv ? (uint8_t)(~raw) : raw;
                    assert(dst_p[i] == expect);
                }
            }
        }
    }

    printf("test_imaging_neon: PASS\n");
    return 0;
}
