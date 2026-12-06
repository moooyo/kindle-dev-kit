# Glyph cache capacity, idle pre-warming, and text draw fast path

This directory retains the published `i-slint-renderer-software` 1.17.1 source.
Original licensing declarations and notices remain unchanged; no project-license
choice or dependency upgrade is made.

## Summary of local modifications

1. **Expanded vector glyph LRU cache (`fonts/vectorfont.rs`)**: Raises the
   thread-local `GLYPH_CACHE` alpha-map weight ceiling from `1 MiB` to `8 MiB`
   so high-DPI CJK reading pages (~2.3 KiB per 48 px glyph) retain working
   character sets across turns instead of thrashing on every page.
2. **Direct glyph rendering without per-run font metrics parsing
   (`fonts/vectorfont.rs`, `lib.rs`)**: `draw_glyph_run` renders directly via
   `render_vector_glyph_direct` using the cached Swash font key/offset rather
   than constructing a `VectorFont` and re-parsing `skrifa` font metrics on
   every glyph run.
3. **Skip unused pixel-font lookup when no bitmap fonts are registered
   (`fonts.rs`, `lib.rs`)**: `draw_text` dispatches straight to
   `sharedparley::draw_text` when `BITMAP_FONTS` is empty and Parley is enabled.
4. **Bounded incremental glyph pre-warming (`fonts/vectorfont.rs`, `lib.rs`)**:
   Exposes `SoftwareRenderer::prewarm_text_glyphs` so the reader can rasterize a
   bounded number of uncached glyphs for the upcoming page during idle ticks.
5. **Division-free premultiply and AlphaMap glyph fast path (`draw_functions.rs`)**:
   Replaces `/ 255` integer division in `PremultipliedRgbaColor::premultiply`
   with the bit-exact `(t + 1 + (t >> 8)) >> 8` identity, skips zero-coverage
   pixels in `TexturePixelFormat::AlphaMap`, and stores solid `0xff` glyph
   interior pixels directly when `alpha == 0xff`.
