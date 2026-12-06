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

    /* 3. Margin scanner & gray8->rgb8 */
    uint8_t line[37];
    memset(line, 250, sizeof(line));
    assert(kindle_neon_find_first_below(line, 37, 240) == 37);
    assert(kindle_neon_find_last_below(line, 37, 240) == 37);
    line[5] = 100;
    line[31] = 120;
    assert(kindle_neon_find_first_below(line, 37, 240) == 5);
    assert(kindle_neon_find_last_below(line, 37, 240) == 31);

    uint8_t expanded[3 * 21];
    kindle_neon_gray8_to_rgb8(expanded, line, 21);
    for (size_t i = 0; i < 21; ++i) {
        assert(expanded[3 * i] == line[i]);
        assert(expanded[3 * i + 1] == line[i]);
        assert(expanded[3 * i + 2] == line[i]);
    }

    printf("test_imaging_neon: PASS\n");
    return 0;
}
