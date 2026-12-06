# T9 Roadmap: Final Capstone Consolidation

T9 closes out the remaining small, zero-external-crate cross-app seams
identified by the full four-app (`aidokuForKindle`, `weread`, `bilicomics`,
`legado-kindle`) inventory at `b16ebdc`:

1. **Canonical Pinyin Dictionary Asset (`assets/pinyin/`)**
   - Stores the byte-identical 65,105-row AOSP Pinyin `dictionary.tsv`,
     `generate_dictionary.py`, and `LICENSE-AOSP.txt` Apache-2.0 provenance in
     one canonical location alongside `crates/kindle-ime`.
   - Large multi-variant CJK `.otf.gz` font bundles are intentionally kept out
     of the main git repository to avoid bloating submodule clones.

2. **Four Compact Zero-Dependency Rust Primitives**
   - `kindle-hw::wake_gate` (`WakeGate`): lock-free coalesced event-loop wake
     gate (`request -> begin_dispatch / post_failed -> stop`).
   - `kindle-imaging::fit` (`FitMode`, `FitOptions`, `RectU32`, `FitPlan`,
     `plan_image_fit`): pre-allocation pixel-space fit/crop geometry planner.
   - `kindle-hw::archive_guard` (`validate_archive_member_name`,
     `ArchiveBudget`, `ArchiveBudgetTracker`, `decode_text_with_bom`): archive
     member-name safety, entry/byte budget accounting, and UTF-8/UTF-16 BOM
     decoding.
   - `kindle-hw::child_pool` (`ChildPermitPool`): lock-free bounded child
     capacity ledger across `active -> retired -> reaped` transitions.

3. **Packaging & Launcher Script Primitives**
   - `tools/arm_elf_check.py`: extended with strict release ELF verification
     (`ElfLinkMode::{Any, StaticOnly, DynamicAllowed}`, ARM EABI v5 / hard-float
     `e_flags`, and `PT_INTERP`/`PT_DYNAMIC` program-header inspection).
   - `sh/kindle-launcher-lib.sh`: added Upstart `statusbar` ownership helpers
     (`kindle_statusbar_running`, `kindle_statusbar_stop_owned`,
     `kindle_statusbar_restore_owned`) with host unit tests.
