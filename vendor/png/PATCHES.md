# Local Patches to `png` 0.18.1

1. Added `src/filter/arm_neon.rs` gated on `#[cfg(all(target_arch = "arm", target_feature = "neon"))]` with bit-exact ARMv7 NEON inline assembly scanline unfilter kernels tuned for in-order Cortex-A53/A55:
   - `Up` (16-byte / 8-byte `vadd.i8`, -23 ms on 1600x2400 RGBA)
   - `Paeth` 4 bpp (branchless 4-channel parallel `vsubl.u8` / `vabs.s16` / `vcge.u16` / `vbsl` predictor, -48 ms on 1600x2400 RGBA)
   (Serial carry chains—`Sub`, `Avg`, unaligned 3 bpp `Paeth`—remain scalar where Cortex-A53 avoids NEON forwarding stalls.)
2. Wired ARMv7 NEON dispatch into `src/filter/mod.rs` and `src/filter/paeth.rs` while leaving scalar behavior unchanged on non-NEON targets.
3. Stripped unused upstream `examples/` and `benches/` entries from `Cargo.toml` for lean vendoring.
