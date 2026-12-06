# Local Patches to `png` 0.18.1

1. Added `src/filter/arm_neon.rs` gated on `#[cfg(all(target_arch = "arm", target_feature = "neon"))]` with bit-exact ARMv7 NEON inline assembly scanline unfilter kernels:
   - `Up` (16-byte / 8-byte `vadd.i8`)
   - `Sub` 1 bpp (16-byte Hillis-Steele prefix sum via `vext.8` + `vadd.i8`) and 4 bpp (4-pixel parallel prefix sum)
   - `Avg` 3 bpp and 4 bpp (`vhadd.u8` + `vadd.i8`)
   - `Paeth` 3 bpp and 4 bpp (branchless 3/4-channel parallel `vsubl.u8` / `vabs.s16` / `vcge.u16` / `vbsl` predictor)
2. Wired ARMv7 NEON dispatch into `src/filter/mod.rs` and `src/filter/paeth.rs` while leaving scalar behavior unchanged on non-NEON targets.
3. Stripped unused upstream `examples/` and `benches/` entries from `Cargo.toml` for lean vendoring.
