# Local Patches to `image-webp` 0.2.5

1. Added `WebPDecoder::read_luma_image(&mut self, buf: &mut [u8])` and `Vp8Decoder::decode_frame_luma_only`:
   - For non-animated lossy VP8 frames, decodes only the Y plane while keeping arithmetic decoder state and `non_zero_dct` bit-exact: skips `ubuf`/`vbuf` allocation, chroma `idct4x4`, `intra_predict_chroma`, chroma `loop_filter`, and YUV->RGB fancy upsampling.
   - For lossy VP8 + `ALPH`, unfilters alpha directly in a 1-byte plane and composites Y onto opaque white (`255`).
   - For lossless VP8L, converts directly from the decoded RGBA buffer to Rec.709 luma without an extra RGBA->RGB copy.
2. Added DC-only `idct4x4` fast path (`!n && block[0] != 0`) and zero-block `iwht4x4` skip, and reused macroblock row border buffers via `.fill(129)` instead of per-row heap allocations.
3. Added `src/lossy/arm_neon.rs` gated on `#[cfg(all(target_arch = "arm", target_feature = "neon"))]` with bit-exact ARMv7 NEON inline assembly for:
   - 4x4 VP8 `idct4x4` (`vmull.s32` + `vshrn.i64 #16`, bit-exact with RFC 6386 `i64` arithmetic)
   - 4x4 VP8 `iwht4x4`
   - 16-pixel vertical `simple_segment_vertical_16` loop filter
   - 16-pixel vertical `vertical_filter_mask_16` edge & zero-delta fast-skip mask for normal loop filtering
