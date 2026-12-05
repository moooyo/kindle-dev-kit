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
