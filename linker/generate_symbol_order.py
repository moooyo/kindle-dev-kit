#!/usr/bin/env python3
"""Generate an LLD `--symbol-ordering-file` packing cold-startup functions
contiguously at the start of `.text` for ARMv7 Kindle Slint builds.

Pass 1 links the binary with `rust-lld --Map=<map_path>` (and an empty ordering
file so crate metadata hashes stay identical). This script optionally walks the
Slint-generated `app.rs` component graph from configured `hot_root_prefixes`
(pruning configured `cold_screen_tokens`), parses `<map_path>`, and emits exact
mangled symbols in chronological startup phase order:
  - Phase 0:  CRT / libc / entry points
  - Phase 10: Rust std / alloc / core startup primitives
  - Phase 20: Kindle backend (`slint_backend_kindle`, `kindle_hot_pages`) & app boot
  - Phase 30: Slint generated hot `InnerAppWindow` & global initializers
  - Phase 31: Slint generated hot Frame #1 child components
  - Phase 40: Slint software renderer, text shaping (`fontique`, `parley`, `harfrust`, `skrifa`, `swash`, `zeno`, `read_fonts`)
  - Phase 50: SQLite (`rusqlite`, `sqlite3`) & app startup/store modules
"""

from __future__ import annotations

import argparse
from collections import defaultdict, deque
from collections.abc import Mapping, Sequence
import json
from pathlib import Path
import re


DEFAULT_COLD_CRATE_RE = re.compile(
    r"(?:^|[^A-Za-z0-9_])(?:"
    r"reqwest|hyper|hyper_util|rustls|rustls_webpki|rustls_pki_types|ring|webpki|"
    r"h2|tower|tower_service|tower_http|scraper|html5ever|markup5ever|selectors|"
    r"cssparser|zip|qrcode|roxmltree|flate2|miniz_oxide|zlib_rs|zune_jpeg|gif|"
    r"weezl|image_webp|moxcms|png|fdeflate|pulldown_cmark|backtrace_rs|gimli|"
    r"addr2line|object|wasmi|wasmi_core|wasmi_ir|wasmparser|wast|resvg|usvg|tiny_skia"
    r")::"
)

DEFAULT_COLD_SYMBOLS = (
    "i_slint_core::accessibility",
    "skrifa::outline::varc",
    "sqlite3Fts",
    "sqlite3Rtree",
    "ring_core_",
    "item_element_infos",
    "accessible_string_property",
    "accessibility_action",
    "supported_accessibility_actions",
    "std::backtrace::",
    "core::fmt::float",
    "core::num::flt2dec",
    "core::num::dec2flt",
    "drop_in_place",
    "Debug>::fmt",
)

DEFAULT_HOT_UNLIKELY = (
    "once_cell::",
    "core::cell::once::",
    "std::sync::once_lock::",
    "std::sync::once::",
    "std::sys::thread_local::",
    "alloc::raw_vec::RawVec",
    "hashbrown::raw::RawTable",
    "smallvec::SmallVec",
    "ItemTreeVTable>::new::get_subtree",
    "foldhash::hash_bytes_long",
    "parking_lot",
)

DEFAULT_COLD_UNLIKELY = (
    "assert_failed",
    "panic",
    "handle_error",
    "handle_alloc_error",
    "capacity_overflow",
    "expect_failed",
    "unwrap_failed",
    "slice_index",
    "out_of_bounds",
    "fabricate_nul_error",
    "invalid_type",
    "content_unexpected",
    "ext_context",
    "Error>::construct",
)

STD_CORE_PREFIXES = (
    "__rustc::",
    "std::rt",
    "std::sys",
    "std::env",
    "std::io",
    "std::fs",
    "std::path",
    "std::thread",
    "std::sync",
    "std::ffi",
    "std::time",
    "std::collections",
    "std::hash",
    "std::panicking",
    "std::process",
    "std::os::",
    "std::cell",
    "std::ptr",
    "std::mem",
    "std::fmt",
    "alloc::raw_vec",
    "alloc::vec",
    "alloc::alloc",
    "alloc::string",
    "alloc::sync",
    "alloc::rc",
    "alloc::collections",
    "alloc::boxed",
    "alloc::slice",
    "alloc::fmt",
    "alloc::io::",
    "alloc::ffi::",
    "core::slice::",
    "core::str::",
    "core::ptr::",
    "core::mem::",
    "core::ops::",
    "core::iter::",
    "core::option::",
    "core::result::",
    "core::hash::",
    "core::fmt::",
    "core::num::",
    "core::char::",
    "core::unicode::",
    "core::cell::",
    "core::cmp::",
    "core::panicking::",
    "core::array::",
    "core::ascii::",
    "core::io::",
)

SLINT_SHAPING_PREFIXES = (
    "kindle_eink_ui::",
    "kindle_fonts::",
    "kindle_hw::",
    "kindle_imaging::",
    "kindle_text_layout::",
    "kindle_ime::",
    "kindle_hot_pages::",
    "i_slint_renderer_software::",
    "i_slint_core::",
    "fontique::",
    "parley::",
    "harfrust::",
    "skrifa::",
    "read_fonts::",
    "swash::",
    "zeno::",
)

HEX_ROW_RE = re.compile(
    r"^\s*([0-9a-fA-F]+)\s+([0-9a-fA-F]+)\s+([0-9a-fA-F]+)\s+(\d+) (.*)$"
)
INNER_BLOCK_RE = re.compile(
    r"(?m)^[ \t]*(?:struct|impl(?:\s*<[^>]*>)?(?:\s+[\w:<>]+\s+for)?)\s+(Inner[A-Za-z0-9_]+)"
)
INNER_IDENT_RE = re.compile(r"\bInner[A-Za-z0-9_]+\b")
SLINT_MOD_PREFIX_RE = re.compile(r"slint_generated[A-Za-z0-9_]+::")
RUST_HASH_SUFFIX_RE = re.compile(r"::h[0-9a-f]{16}\b")
RUST_V0_CRATE_HASH_RE = re.compile(r"\[[0-9a-f]{16}\]::")


def canonical_trace_key(demangled: str, mangled: str) -> str:
    """Return a rebuild-stable symbol identity for matching real-device traces."""
    raw = demangled.strip() if demangled and demangled.strip() else mangled.strip()
    key = RUST_HASH_SUFFIX_RE.sub("", raw)
    key = RUST_V0_CRATE_HASH_RE.sub("::", key)
    return key


CHRONOLOGICAL_HEADER = "# trace-order: chronological"
MANDATORY_ENTRY_ORDER = {
    "_start": 0,
    "__libc_start_main": 1,
    "main": 2,
}


def load_trace_symbols(trace_path: Path) -> set[str]:
    """Load canonical symbol keys from a trace file (one key per non-comment line)."""
    keys: set[str] = set()
    for line in trace_path.read_text(encoding="utf-8", errors="replace").splitlines():
        stripped = line.strip()
        if not stripped or stripped.startswith("#"):
            continue
        keys.add(canonical_trace_key(stripped, stripped))
    return keys


def load_trace_symbol_order(trace_path: Path) -> dict[str, int] | set[str]:
    """Load trace symbols, preserving exact chronological order when declared.

    Files with `# trace-order: chronological` (e.g. from `extract_trace_order.py`)
    return a `dict[str, int]` mapping each canonical key to its first-execution
    index. Unordered traces (e.g. from `extract_mincore_trace.py`) return a
    `set[str]` so Tier 0 falls back to heuristic startup-phase ordering.
    """
    chronological = False
    ordered: dict[str, int] = {}
    unordered: set[str] = set()
    for line in trace_path.read_text(encoding="utf-8", errors="replace").splitlines():
        stripped = line.strip()
        if not stripped:
            continue
        if stripped.startswith("#"):
            if stripped.lower() == CHRONOLOGICAL_HEADER:
                chronological = True
            continue
        key = canonical_trace_key(stripped, stripped)
        if not key:
            continue
        if key not in ordered:
            ordered[key] = len(ordered)
        unordered.add(key)
    return ordered if chronological else unordered


def extract_brace_block(text: str, start: int) -> str:
    """Return the balanced `{ ... }` block starting at or after `start`."""
    brace = text.find("{", start)
    if brace == -1:
        return ""
    depth = 0
    in_str = False
    escape = False
    for idx in range(brace, len(text)):
        ch = text[idx]
        if in_str:
            if escape:
                escape = False
            elif ch == "\\":
                escape = True
            elif ch == '"':
                in_str = False
            continue
        if ch == '"':
            in_str = True
        elif ch == "{":
            depth += 1
        elif ch == "}":
            depth -= 1
            if depth == 0:
                return text[start : idx + 1]
    return text[start:]


def collect_hot_slint_inners(
    app_rs: Path,
    hot_root_prefixes: tuple[str, ...],
    cold_screen_tokens: tuple[str, ...],
) -> set[str]:
    text = app_rs.read_text(encoding="utf-8", errors="replace")
    all_inners: set[str] = set()
    refs: dict[str, set[str]] = defaultdict(set)
    bodies: dict[str, list[str]] = defaultdict(list)

    for match in INNER_BLOCK_RE.finditer(text):
        owner = match.group(1)
        all_inners.add(owner)
        body = extract_brace_block(text, match.start())
        bodies[owner].append(body)
        for ref in INNER_IDENT_RE.findall(body):
            if ref != owner:
                refs[owner].add(ref)

    def is_hot_root(name: str) -> bool:
        return any(name == p or name.startswith(p + "_") for p in hot_root_prefixes)

    def is_cold(name: str) -> bool:
        if is_hot_root(name):
            return False
        low = name.lower()
        if any(tok.lower() in low for tok in cold_screen_tokens):
            return True
        joined = "\n".join(bodies.get(name, ()))
        return any(tok in joined for tok in cold_screen_tokens)

    hot: set[str] = set()
    queue: deque[str] = deque()
    for root in sorted(all_inners):
        if is_hot_root(root):
            hot.add(root)
            queue.append(root)
    while queue:
        cur = queue.popleft()
        for nxt in refs.get(cur, ()):
            if nxt not in hot and not is_cold(nxt):
                hot.add(nxt)
                queue.append(nxt)
    return hot


def parse_lld_text_symbols_with_vma(map_path: Path) -> list[tuple[int, int, str, str, str, bool]]:
    """Parse LLD `--Map` output into `(vma, size, obj, mangled, demangled, is_unlikely)` rows."""
    in_text = False
    entries: list[tuple[int, int, str, str, str, bool]] = []
    cur_obj = ""
    cur_sz = 0
    cur_sec_vma = 0
    cur_mangled: str | None = None
    cur_unlikely = False

    with map_path.open("r", encoding="utf-8", errors="replace") as handle:
        for line in handle:
            match = HEX_ROW_RE.match(line)
            if not match:
                continue
            vma_hex, _, sz_hex, _, rest = match.groups()
            vma = int(vma_hex, 16)
            size = int(sz_hex, 16)
            lead = len(rest) - len(rest.lstrip(" "))
            text = rest.strip()
            if lead == 0:
                in_text = text == ".text"
                cur_mangled = None
                cur_unlikely = False
                continue
            if not in_text:
                continue
            if lead == 8 and ":(" in text and text.endswith(")"):
                cur_obj, cur_sec = text.split(":(", 1)
                cur_sec = cur_sec[:-1]
                cur_sz = size
                cur_sec_vma = vma
                if cur_sec.startswith(".text.unlikely."):
                    cur_mangled = cur_sec[15:]
                    cur_unlikely = True
                elif cur_sec.startswith(".text."):
                    cur_mangled = cur_sec[6:]
                    cur_unlikely = False
                else:
                    cur_mangled = None
                    cur_unlikely = False
            elif lead == 16 and text and not text.startswith("$"):
                if cur_sz == 0 and cur_mangled is None:
                    continue
                mangled = cur_mangled if cur_mangled else text
                use_sz = size if size > 0 else cur_sz
                use_vma = vma if vma > 0 else cur_sec_vma
                entries.append((use_vma, use_sz, cur_obj, mangled, text, cur_unlikely))
                if cur_mangled:
                    cur_mangled = None
                    cur_sz = 0
                    cur_unlikely = False
    return entries


def parse_lld_text_symbols(map_path: Path) -> list[tuple[int, str, str, str, bool]]:
    """Parse LLD `--Map` output into `(size, obj, mangled, demangled, is_unlikely)` rows."""
    return [
        (size, obj, mangled, demangled, is_unlikely)
        for _vma, size, obj, mangled, demangled, is_unlikely in parse_lld_text_symbols_with_vma(
            map_path
        )
    ]


def normalize_demangled(symbol: str) -> str:
    stripped = symbol.lstrip("<& ")
    return stripped[4:] if stripped.startswith("mut ") else stripped


def classify_symbol(
    obj: str,
    mangled: str,
    demangled: str,
    *,
    is_unlikely: bool,
    hot_inners: set[str],
    profile: dict[str, object],
) -> int | None:
    hot_unlikely = DEFAULT_HOT_UNLIKELY + tuple(profile.get("hot_unlikely_tokens", ()))
    cold_unlikely = DEFAULT_COLD_UNLIKELY + tuple(profile.get("cold_unlikely_tokens", ()))
    cold_symbols = DEFAULT_COLD_SYMBOLS + tuple(profile.get("cold_symbol_exclude", ()))
    cold_slint_tail = tuple(profile.get("cold_slint_tail_tokens", ()))
    startup_models = tuple(profile.get("startup_global_models", ()))
    app_boot_prefixes = tuple(profile.get("app_boot_prefixes", ()))
    app_shaping_prefixes = tuple(profile.get("app_shaping_prefixes", ()))
    app_store_prefixes = tuple(profile.get("app_store_prefixes", ()))

    if is_unlikely:
        if any(tok in demangled for tok in cold_unlikely):
            return None
        if not any(tok in demangled for tok in hot_unlikely):
            return None

    if any(tok in demangled for tok in cold_symbols) or DEFAULT_COLD_CRATE_RE.search(demangled):
        if mangled in ("sqlite3RtreeInit", "sqlite3Fts3Init", "sqlite3Fts5Init"):
            return 50
        return None

    ndm = normalize_demangled(demangled)

    if "slint_generated" in demangled:
        tail = SLINT_MOD_PREFIX_RE.sub("", demangled)
        if "i_slint_core::model::repeater::Conditional<" in demangled:
            return 30
        inners = INNER_IDENT_RE.findall(tail)
        if inners:
            if all(inner in hot_inners for inner in inners):
                return 30 if "InnerAppWindow" in inners else 31
            if all(inner in hot_inners or inner.endswith("Model") for inner in inners) and (
                "::init" in tail or "::new" in tail
            ):
                return 30
            return None
        if "as i_slint_core::api::Global<" in tail or any(
            f"{model}>::set_" in tail for model in startup_models
        ):
            return 30
        if any(tok in tail for tok in cold_slint_tail):
            return None
        return 30

    if (
        "libc.a" in obj
        or "crt" in obj
        or "libcompiler_builtins" in obj
        or mangled in ("_start", "main", "__libc_start_main")
    ):
        return 0
    if ndm.startswith(STD_CORE_PREFIXES):
        return 10
    if ndm.startswith(("slint_backend_kindle::", "kindle_hot_pages::")) or ndm.startswith(app_boot_prefixes):
        return 20
    if (
        ndm.startswith(SLINT_SHAPING_PREFIXES)
        or ndm.startswith(
            (
                "fontconfig_sys::",
                "libloading::",
                "owned_ttf_parser::",
                "ttf_parser::",
            )
        )
        or ndm.startswith(app_shaping_prefixes)
    ):
        return 40
    if (
        "libsqlite3" in obj
        or demangled.startswith("sqlite3")
        or mangled.startswith("sqlite3")
        or ndm.startswith(
            (
                "rusqlite::",
                "libsqlite3_sys::",
                "fallible_iterator::",
                "fallible_streaming_iterator::",
                "serde_json::",
                "serde_core::",
                "serde::",
                "itoa::",
                "ryu::",
                "parking_lot",
            )
        )
        or (
            "serde_core::" in demangled
            and ndm.startswith(
                (
                    "core::marker::PhantomData<",
                    "bool as ",
                    "u8 as ",
                    "u16 as ",
                    "u32 as ",
                    "u64 as ",
                    "i32 as ",
                    "i64 as ",
                    "usize as ",
                    "isize as ",
                )
            )
        )
        or ndm.startswith(app_store_prefixes)
    ):
        return 50
    if ndm.startswith(
        (
            "u8 as ",
            "u16 as ",
            "u32 as ",
            "u64 as ",
            "i32 as ",
            "i64 as ",
            "usize as ",
            "isize as ",
            "bool as ",
            "char as ",
            "[u8] as ",
        )
    ) and any(tok in demangled for tok in ("alloc::", "core::", "std::")):
        return 10
    return None


def generate_order_with_stats(
    map_path: Path,
    profile: dict[str, object],
    slint_app_rs: Path | None = None,
    trace_symbols: set[str] | Mapping[str, int] | Sequence[str] | None = None,
) -> tuple[list[str], dict[str, int]]:
    hot_inners: set[str] = set()
    if slint_app_rs is not None:
        hot_inners = collect_hot_slint_inners(
            slint_app_rs,
            tuple(profile.get("hot_root_prefixes", ("InnerAppWindow",))),
            tuple(profile.get("cold_screen_tokens", ())),
        )

    trace_rank: dict[str, int] | None = None
    trace_set: set[str] | None = None
    if trace_symbols is not None:
        if isinstance(trace_symbols, Mapping):
            trace_rank = {}
            for raw_key, rank in trace_symbols.items():
                key = canonical_trace_key(raw_key, raw_key)
                if key and (key not in trace_rank or rank < trace_rank[key]):
                    trace_rank[key] = rank
        elif isinstance(trace_symbols, Sequence) and not isinstance(trace_symbols, (str, bytes)):
            trace_rank = {}
            for idx, raw_key in enumerate(trace_symbols):
                key = canonical_trace_key(raw_key, raw_key)
                if key and key not in trace_rank:
                    trace_rank[key] = idx
        else:
            trace_set = set(trace_symbols)

    entries = parse_lld_text_symbols(map_path)
    tier0_buckets: dict[int, list[str]] = defaultdict(list)
    tier0_chrono: list[tuple[int, int, int, str]] = []
    tier0_bytes = 0
    tier0_count = 0
    tier1_buckets: dict[int, list[str]] = defaultdict(list)
    tier1_bytes = 0
    seen: set[str] = set()
    total_bytes = sum(entry[0] for entry in entries)
    for size, obj, mangled, demangled, is_unlikely in entries:
        if mangled in seen:
            continue
        phase = classify_symbol(
            obj,
            mangled,
            demangled,
            is_unlikely=is_unlikely,
            hot_inners=hot_inners,
            profile=profile,
        )
        if trace_rank is not None:
            key = canonical_trace_key(demangled, mangled)
            rank = None if is_unlikely else trace_rank.get(key)
            is_mandatory_entry = mangled in MANDATORY_ENTRY_ORDER
            if rank is not None or is_mandatory_entry:
                seen.add(mangled)
                if rank is not None:
                    tier0_chrono.append((1, rank, len(tier0_chrono), mangled))
                else:
                    tier0_chrono.append(
                        (0, MANDATORY_ENTRY_ORDER[mangled], len(tier0_chrono), mangled)
                    )
                tier0_bytes += size
                tier0_count += 1
                continue
        elif trace_set is not None:
            key = canonical_trace_key(demangled, mangled)
            in_trace = (not is_unlikely) and (key in trace_set)
            is_mandatory_entry = mangled in MANDATORY_ENTRY_ORDER
            if in_trace or is_mandatory_entry:
                seen.add(mangled)
                tier0_buckets[phase if phase is not None else 55].append(mangled)
                tier0_bytes += size
                tier0_count += 1
                continue
        if phase is not None:
            seen.add(mangled)
            tier1_buckets[phase].append(mangled)
            tier1_bytes += size

    ordered: list[str] = []
    if trace_rank is not None:
        tier0_chrono.sort()
        ordered.extend(sym for _group, _rank, _seq, sym in tier0_chrono)
    else:
        for phase in sorted(tier0_buckets):
            ordered.extend(tier0_buckets[phase])
    for phase in sorted(tier1_buckets):
        ordered.extend(tier1_buckets[phase])

    hot_bytes = tier0_bytes + tier1_bytes
    return ordered, {
        "symbols": len(ordered),
        "trace_symbols": tier0_count,
        "trace_bytes": tier0_bytes,
        "fallback_bytes": tier1_bytes,
        "hot_bytes": hot_bytes,
        "total_bytes": total_bytes,
        "hot_inners": len(hot_inners),
    }


def generate_order(
    map_path: Path,
    profile: dict[str, object],
    slint_app_rs: Path | None = None,
    trace_symbols: set[str] | Mapping[str, int] | Sequence[str] | None = None,
) -> list[str]:
    ordered, _stats = generate_order_with_stats(
        map_path, profile, slint_app_rs, trace_symbols=trace_symbols
    )
    return ordered


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--map", type=Path, required=True, help="LLD --Map file from Pass 1")
    parser.add_argument("--profile", type=Path, help="Optional app ordering profile JSON")
    parser.add_argument(
        "--slint-app-rs",
        "--app-rs",
        dest="slint_app_rs",
        type=Path,
        help="Optional Slint generated app.rs for component-graph pruning",
    )
    parser.add_argument(
        "--trace-symbols",
        type=Path,
        help="Optional real-device cold-start canonical symbol trace (packs traced symbols in Tier 0 ahead of heuristics)",
    )
    parser.add_argument("--output", type=Path, required=True, help="Output --symbol-ordering-file path")
    parser.add_argument("--summary", action="store_true", help="Print hot/total .text byte summary")
    args = parser.parse_args(argv)

    profile = json.loads(args.profile.read_text(encoding="utf-8")) if args.profile else {}
    trace_spec = load_trace_symbol_order(args.trace_symbols) if args.trace_symbols else None
    ordered, stats = generate_order_with_stats(
        args.map, profile, args.slint_app_rs, trace_symbols=trace_spec
    )
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text("\n".join(ordered) + ("\n" if ordered else ""), encoding="utf-8")
    if args.summary:
        if trace_spec is not None:
            trace_mode = "chronological" if isinstance(trace_spec, Mapping) else "unordered"
            print(
                f"wrote {stats['symbols']} symbols "
                f"(tier0_trace[{trace_mode}]={stats['trace_symbols']} syms / {stats['trace_bytes'] / (1024 * 1024):.2f} MB, "
                f"tier1_fallback={stats['fallback_bytes'] / (1024 * 1024):.2f} MB, "
                f"total={stats['total_bytes'] / (1024 * 1024):.2f} MB, "
                f"hot_inners={stats['hot_inners']}) to {args.output}"
            )
        else:
            print(
                f"wrote {stats['symbols']} symbols "
                f"({stats['hot_bytes'] / (1024 * 1024):.2f} MB / "
                f"{stats['total_bytes'] / (1024 * 1024):.2f} MB, "
                f"hot_inners={stats['hot_inners']}) to {args.output}"
            )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
