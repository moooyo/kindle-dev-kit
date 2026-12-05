# Third-Party Notices and Provenance

`kindle-dev-kit` is an original shared infrastructure repository for Kindle
applications (`aidokuForKindle`, `weread`, `bilicomics`).

## Runtime Dependencies

- `tools/` (Python 3 standard library only; zero third-party Python packages).
- `c/hot_pages/` and `c/dbus_lipc/` (POSIX/Linux C11 standard headers only; zero
  external C libraries; compiles cleanly as static ARMv7 musl binaries).
- `crates/kindle-fonts/` and `crates/kindle-hot-pages/` depend only on
  `libc = "0.2"` (MIT OR Apache-2.0), which is already present in each
  consuming application's offline Cargo vendor tree.
- `crates/kindle-hw/` depends only on `libc = "0.2"` and `log = "0.4"` (MIT OR
  Apache-2.0), both already present in each consuming application's offline
  Cargo vendor tree. Its EPDC kernel ABI definitions and hardware primitives
  consolidate code originally adapted from `slint-backend-kindle` (MIT OR
  Apache-2.0) and reviewed against KOReader / FBInk public references.

## Provenance

When consuming `kindle-dev-kit` as a pinned Git submodule, record the pinned
commit SHA and include `LICENSE` and this notice file in packaged third-party
attributions as required by each application's packaging policy.
