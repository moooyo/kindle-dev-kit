# New Kindle App Starter Template

Copy these files into a new Kindle application repository (such as a pure-text
reader or comic reader) to integrate `kindle-dev-kit` with zero external crate
bloat and standard `test-env` / physical Kindle tooling.

## Quick Setup

1. Pin `kindle-dev-kit` as a Git submodule:
   ```sh
   git submodule add https://github.com/moooyo/kindle-dev-kit.git third_party/kindle-dev-kit
   ```
2. Adapt `Cargo.toml.example` and `build.rs.example` to your app name and reader
   layer (`@kindle-ui/reader/text` for text apps or `@kindle-ui/reader/comic`
   for comic apps — Slint tree-shakes unused layers at compile time).
3. Copy `scripts/kindle_device_lock.py` to serialize all physical Kindle access
   through `third_party/kindle-dev-kit/tools/device_lock.py`
   (`/var/lib/kindle-physical/device.lock` via kernel-blocking `flock(2)`).
4. Copy `packaging/kual/{menu.json,config.xml}` and replace `<APP_ID>` /
   `<APP_TITLE>`.
5. Run all builds and tests on `test-env` inside
   `/opt/kindle-toolchain/ubuntu-run` with `CARGO_BUILD_JOBS=10` (use
   `--profile release-fast` for faster parallel day-to-day iteration, and keep
   `--release` for cold-start benchmarks and official bundles — see
   `docs/build-profiles-benchmark.md`), and package official `main` bundles with
   `third_party/kindle-dev-kit/tools/byte_verified_zip.py --byte-verified`.
