# Third-Party Notices and Provenance

`kindle-dev-kit` is an original shared infrastructure repository for Kindle
applications (`aidokuForKindle`, `weread`, `bilicomics`).

## Runtime Dependencies

- `tools/` (Python 3 standard library only; zero third-party Python packages).
- `c/hot_pages/` and `c/dbus_lipc/` (POSIX/Linux C11 standard headers only; zero
  external C libraries; compiles cleanly as static ARMv7 musl binaries).
- `crates/kindle-hot-pages/` depends only on `libc = "0.2"` (MIT OR Apache-2.0),
  which is already present in each consuming application's offline Cargo vendor
  tree.

## Provenance

When consuming `kindle-dev-kit` as a pinned Git submodule, record the pinned
commit SHA and include `LICENSE` and this notice file in packaged third-party
attributions as required by each application's packaging policy.
