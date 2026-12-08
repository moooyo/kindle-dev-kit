# Third-Party Notices and Provenance

`kindle-dev-kit` is an original shared infrastructure repository for Kindle
applications (`aidokuForKindle`, `weread`, `bilicomics`).

## Runtime Dependencies

- `tools/` runtime, CI, and packaging scripts (`arm_elf_check.py`,
  `byte_verified_zip.py`, `device_lock.py`, `package_dev_bundle.py`,
  `repo_lint.py`) use Python 3 standard library only; offline asset generators
  (`prepare_startup_splash.py`, `prepare_startup_subsets.py`) use `PIL` and
  `fontTools` respectively.
- `c/hot_pages/` and `c/dbus_lipc/` (POSIX/Linux C11 standard headers only; zero
  external C libraries; compiles cleanly as static ARMv7 musl binaries).
- `crates/kindle-eink-ui/` depends on internal workspace crates (`kindle-hw`,
  `kindle-imaging`, `kindle-ime`, `kindle-text-layout`), `libc = "0.2"`, and
  optionally `skrifa = "0.42"` (MIT OR Apache-2.0) for OpenType/TrueType glyph
  outline loading.
- `crates/kindle-fonts/` and `crates/kindle-hot-pages/` depend only on
  `libc = "0.2"` (MIT OR Apache-2.0), which is already present in each
  consuming application's offline Cargo vendor tree.
- `crates/kindle-hw/` depends only on `libc = "0.2"` and `log = "0.4"` (MIT OR
  Apache-2.0), both already present in each consuming application's offline
  Cargo vendor tree. Its EPDC kernel ABI definitions and hardware primitives
  consolidate code originally adapted from `slint-backend-kindle` (MIT OR
  Apache-2.0) and reviewed against KOReader / FBInk public references.

## Shared Third-Party Assets and Licenses

- `assets/pinyin/` — Canonical 65,105-entry AOSP PinyinIME dictionary TSV
  (`dictionary.tsv`), deterministic generator (`generate_dictionary.py`), and
  complete upstream Apache License 2.0 notice (`LICENSE-AOSP.txt`, Copyright
  2009 The Android Open Source Project).
- `assets/fonts/` — Canonical upstream SIL Open Font License 1.1 texts for Noto
  Sans CJK SC (`NotoSansCJK-LICENSE.txt`) and Noto Serif CJK SC
  (`NotoSerifCJK-LICENSE.txt`), plus the shared 22 KB bootstrap face
  `StartupSansSC.otf` (derived from Noto Sans CJK SC Regular under OFL-1.1 with
  original Adobe copyright and license metadata preserved). Large `.otf.gz` font
  binaries remain outside this repository.
- `vendor/libjpeg-turbo-3.1.0/` — Decode-only subset of libjpeg-turbo 3.1.0 with
  ARMv7 NEON SIMD routines, distributed under the IJG License, Modified (3-clause)
  BSD License, and zlib License (see `vendor/libjpeg-turbo-3.1.0/LICENSE.md` and
  `vendor/libjpeg-turbo-3.1.0/README.ijg`).

## Provenance

When consuming `kindle-dev-kit` as a pinned Git submodule, record the pinned
commit SHA and include `LICENSE` and this notice file in packaged third-party
attributions as required by each application's packaging policy.
