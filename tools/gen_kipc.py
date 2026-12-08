#!/usr/bin/env python3
"""Schema-first KIPC v2 code generator for C11 and Rust.

Reads `protocol/kipc_v2.json` and generates:
  - `c/launcher/kindle_ipc_wire.h` (with C11 `_Static_assert` checks)
  - `crates/kindle-ipc/src/kipc_wire.rs` (with Rust `const _: () = assert!(...)` checks)

Python 3.9+ stdlib only.
"""

from __future__ import annotations

import argparse
import difflib
import json
from pathlib import Path
import sys
from typing import Any


def _parse_hex(raw: str) -> int:
    if not isinstance(raw, str) or not raw.startswith(("0x", "0X")):
        raise ValueError(f"expected hex string, got {raw!r}")
    return int(raw, 16)


def validate_schema(schema: dict[str, Any]) -> None:
    magic = schema["magic"]
    if not isinstance(magic, str) or len(magic) != 4 or not magic.isascii():
        raise ValueError(f"magic must be 4 ASCII chars, got {magic!r}")

    version = int(schema["version"])
    if not (1 <= version <= 255):
        raise ValueError(f"version must be in 1..=255, got {version}")

    header_bytes = int(schema["header_bytes"])
    max_payload = int(schema["max_payload"])
    max_fds = int(schema["max_fds"])
    if header_bytes <= 0 or not (0 <= max_payload <= 65535) or not (1 <= max_fds <= 8):
        raise ValueError("invalid header_bytes/max_payload/max_fds bounds")

    # Validate contiguous header layout covering [0, header_bytes).
    cursor = 0
    for field in schema["header_fields"]:
        off = int(field["offset"])
        size = int(field["size"])
        if off != cursor or size <= 0:
            raise ValueError(
                f"header field {field['name']!r} expected offset {cursor}, got {off} (size {size})"
            )
        cursor += size
    if cursor != header_bytes:
        raise ValueError(f"header fields total {cursor} bytes != header_bytes {header_bytes}")

    # Validate message types are contiguous 1..=N without duplicates.
    msg_values = [int(m["value"]) for m in schema["message_types"]]
    if not msg_values or msg_values != list(range(1, len(msg_values) + 1)):
        raise ValueError(f"message_types must be contiguous 1..=N, got {msg_values}")

    # Validate non-overlapping 16-bit flag masks.
    used_bits = 0
    for field in schema["flag_fields"]:
        shift = int(field["shift"])
        mask = _parse_hex(field["mask"])
        if mask <= 0 or mask > 0xFFFF:
            raise ValueError(f"flag field {field['name']} mask out of u16 range: {mask:#x}")
        if (used_bits & mask) != 0:
            raise ValueError(f"flag field {field['name']} overlaps existing flag bits")
        if (mask >> shift) << shift != mask:
            raise ValueError(f"flag field {field['name']} mask {mask:#x} misaligned with shift {shift}")
        max_val = mask >> shift
        for val in field["values"]:
            v = int(val["value"])
            if not (0 <= v <= max_val):
                raise ValueError(
                    f"flag field {field['name']} value {val['name']}={v} exceeds mask max {max_val}"
                )
        used_bits |= mask

    for bit_def in schema["flag_bits"]:
        bit = int(bit_def["bit"])
        mask = _parse_hex(bit_def["mask"])
        if not (0 <= bit <= 15) or mask != (1 << bit):
            raise ValueError(f"flag bit {bit_def['name']} mask {mask:#x} != 1 << {bit}")
        if (used_bits & mask) != 0:
            raise ValueError(f"flag bit {bit_def['name']} overlaps existing flag bits")
        used_bits |= mask

    if used_bits > 0xFFFF:
        raise ValueError(f"combined flag masks exceed u16: {used_bits:#x}")

    # Validate FD slot bitmasks.
    fd_slots = schema["fd_slots"]
    if len(fd_slots) != max_fds:
        raise ValueError(f"fd_slots length {len(fd_slots)} != max_fds {max_fds}")
    fd_used = 0
    for idx, slot in enumerate(fd_slots):
        s_idx = int(slot["index"])
        mask = _parse_hex(slot["mask"])
        if s_idx != idx or mask != (1 << idx):
            raise ValueError(f"fd_slot {slot['name']} index/mask mismatch: {s_idx}, {mask:#x}")
        if (fd_used & mask) != 0:
            raise ValueError(f"fd_slot {slot['name']} overlaps existing fd_mask bits")
        fd_used |= mask


def render_c_header(schema: dict[str, Any]) -> str:
    magic = schema["magic"]
    version = int(schema["version"])
    header_bytes = int(schema["header_bytes"])
    max_payload = int(schema["max_payload"])
    max_fds = int(schema["max_fds"])
    env_var = schema["env_fd_var"]

    lines: list[str] = [
        "/* AUTO-GENERATED FROM protocol/kipc_v2.json BY tools/gen_kipc.py — DO NOT EDIT.",
        " *",
        f" * KIPC v{version} binary wire header constants, bitfields, FD slot masks, and",
        " * C11 `_Static_assert` layout invariants.",
        " */",
        "#ifndef KINDLE_IPC_WIRE_H",
        "#define KINDLE_IPC_WIRE_H",
        "",
        "#include <stdint.h>",
        "",
        "#ifdef __cplusplus",
        'extern "C" {',
        "#endif",
        "",
        f'#define KINDLE_SUP_IPC_FD "{env_var}"',
        "",
    ]

    for i, ch in enumerate(magic):
        lines.append(f"#define KINDLE_IPC_MAGIC_{i} ((uint8_t)'{ch}')")

    lines.extend(
        [
            f"#define KINDLE_IPC_PROTOCOL_VERSION {version}U",
            f"#define KINDLE_IPC_HEADER_BYTES {header_bytes}U",
            f"#define KINDLE_IPC_MAX_PAYLOAD {max_payload}U",
            f"#define KINDLE_IPC_MAX_FDS {max_fds}U",
            "#define KINDLE_IPC_MAX_FRAME_BYTES (KINDLE_IPC_HEADER_BYTES + KINDLE_IPC_MAX_PAYLOAD)",
            "",
            "/* Fixed little-endian header byte offsets. */",
        ]
    )

    for field in schema["header_fields"]:
        cname = field["name"].upper()
        lines.append(f"#define KINDLE_IPC_OFF_{cname} {int(field['offset'])}U")

    lines.extend(["", "enum kindle_ipc_msg_type {"])
    for m in schema["message_types"]:
        lines.append(f"    KINDLE_IPC_MSG_{m['name']} = {int(m['value'])},")
    lines.extend(
        [
            "};",
            "",
            f"#define KINDLE_IPC_MSG_TYPE_MIN {int(schema['message_types'][0]['value'])}U",
            f"#define KINDLE_IPC_MSG_TYPE_MAX {int(schema['message_types'][-1]['value'])}U",
            "",
            "/* Snapshot, capability, and FD-presence bit layout inside `flags` (uint16_t). */",
        ]
    )

    mask_names: list[str] = []
    combined_mask = 0
    for field in schema["flag_fields"]:
        prefix = field["c_prefix"]
        shift = int(field["shift"])
        mask = _parse_hex(field["mask"])
        combined_mask |= mask
        mask_name = f"{prefix}_MASK"
        mask_names.append(mask_name)
        lines.append(f"#define {prefix}_SHIFT {shift}U")
        lines.append(f"#define {mask_name} 0x{mask:04X}U")
        for val in field["values"]:
            lines.append(f"#define {prefix}_{val['name']} {int(val['value'])}U")
        lines.append("")

    for bit_def in schema["flag_bits"]:
        mask = _parse_hex(bit_def["mask"])
        combined_mask |= mask
        mname = f"KINDLE_IPC_FLAG_{bit_def['name']}"
        mask_names.append(mname)
        lines.append(f"#define {mname} 0x{mask:04X}U")

    lines.extend(
        [
            "",
            "/* SCM_RIGHTS FD slot bitmask encoded in `payload[0]` when `KINDLE_IPC_FLAG_HAS_FDS` is set.",
            " * Ancillary descriptors are transmitted in ascending bit order (FB0, TOUCH, STYLUS).",
            " */",
        ]
    )

    fd_mask_names: list[str] = []
    fd_all = 0
    for slot in schema["fd_slots"]:
        sname = slot["name"]
        idx = int(slot["index"])
        mask = _parse_hex(slot["mask"])
        fd_all |= mask
        fd_mname = f"KINDLE_IPC_FD_MASK_{sname}"
        fd_mask_names.append(fd_mname)
        lines.append(f"#define KINDLE_IPC_FD_SLOT_{sname} {idx}U")
        lines.append(f"#define {fd_mname} 0x{mask:02X}U")
    lines.append(f"#define KINDLE_IPC_FD_MASK_ALL 0x{fd_all:02X}U")

    # C11 compile-time static assertions.
    sum_expr = " + ".join(mask_names)
    or_expr = " | ".join(mask_names)
    fd_sum_expr = " + ".join(fd_mask_names)
    fd_or_expr = " | ".join(fd_mask_names)

    lines.extend(
        [
            "",
            "#if defined(__STDC_VERSION__) && __STDC_VERSION__ >= 201112L",
            f'_Static_assert(KINDLE_IPC_PROTOCOL_VERSION == {version}U, "KIPC protocol version mismatch");',
            f'_Static_assert(KINDLE_IPC_HEADER_BYTES == {header_bytes}U, "KIPC header size mismatch");',
            f'_Static_assert(KINDLE_IPC_MAX_PAYLOAD == {max_payload}U, "KIPC max payload mismatch");',
            f'_Static_assert(KINDLE_IPC_MAX_FDS == {max_fds}U, "KIPC max fds mismatch");',
            f'_Static_assert((KINDLE_IPC_OFF_RESERVED + 2U) == KINDLE_IPC_HEADER_BYTES, "KIPC header layout mismatch");',
            f'_Static_assert(({sum_expr}) == ({or_expr}), "KIPC flag bitfields must not overlap");',
            f'_Static_assert(({or_expr}) == 0x{combined_mask:04X}U, "KIPC flag mask coverage mismatch");',
            f'_Static_assert(({fd_sum_expr}) == ({fd_or_expr}), "KIPC FD slot masks must not overlap");',
            f'_Static_assert(({fd_or_expr}) == KINDLE_IPC_FD_MASK_ALL, "KIPC FD mask union mismatch");',
            "#endif",
            "",
            "#ifdef __cplusplus",
            "}",
            "#endif",
            "",
            "#endif /* KINDLE_IPC_WIRE_H */",
            "",
        ]
    )

    return "\n".join(lines)


def render_rust_module(schema: dict[str, Any]) -> str:
    magic = schema["magic"]
    version = int(schema["version"])
    header_bytes = int(schema["header_bytes"])
    max_payload = int(schema["max_payload"])
    max_fds = int(schema["max_fds"])
    env_var = schema["env_fd_var"]

    lines: list[str] = [
        "// AUTO-GENERATED FROM protocol/kipc_v2.json BY tools/gen_kipc.py — DO NOT EDIT.",
        "",
        f"//! Schema-generated `KIPC` v{version} wire constants, message discriminators,",
        "//! flag bitmasks, `SCM_RIGHTS` FD slot definitions, and compile-time assertions.",
        "",
        "/// Environment variable carrying the inherited child IPC socket descriptor.",
        f'pub const ENV_SUP_IPC_FD: &str = "{env_var}";',
        "",
        '/// Fixed 4-byte wire magic (`"KIPC"`).',
        f'pub const IPC_MAGIC: [u8; 4] = *b"{magic}";',
        f"/// Wire protocol version (`{version}`).",
        f"pub const IPC_PROTOCOL_VERSION: u8 = {version};",
        "/// Fixed little-endian header size in bytes.",
        f"pub const IPC_HEADER_BYTES: usize = {header_bytes};",
        "/// Maximum payload length per frame in bytes.",
        f"pub const IPC_MAX_PAYLOAD_BYTES: usize = {max_payload};",
        "/// Maximum file descriptors attached per `SCM_RIGHTS` frame.",
        f"pub const IPC_MAX_FDS: usize = {max_fds};",
        "/// Maximum total wire frame size in bytes.",
        "pub const IPC_MAX_FRAME_BYTES: usize = IPC_HEADER_BYTES + IPC_MAX_PAYLOAD_BYTES;",
        "",
        "// Fixed little-endian header byte offsets.",
    ]

    for field in schema["header_fields"]:
        rname = field["name"].upper()
        lines.append(f"pub const OFF_{rname}: usize = {int(field['offset'])};")

    lines.extend(["", "// Non-overlapping `flags: u16` bit layout."])
    mask_names: list[str] = []
    combined_mask = 0
    for field in schema["flag_fields"]:
        rprefix = field["rust_prefix"]
        vprefix = field["rust_val_prefix"]
        shift = int(field["shift"])
        mask = _parse_hex(field["mask"])
        combined_mask |= mask
        mname = f"{rprefix}_MASK"
        mask_names.append(mname)
        lines.append(f"pub const {rprefix}_SHIFT: u16 = {shift};")
        lines.append(f"pub const {mname}: u16 = 0x{mask:04X};")
        for val in field["values"]:
            lines.append(f"pub const {vprefix}_{val['name']}: u16 = {int(val['value'])};")
        lines.append("")

    for bit_def in schema["flag_bits"]:
        mask = _parse_hex(bit_def["mask"])
        combined_mask |= mask
        mname = f"FLAG_{bit_def['name']}"
        mask_names.append(mname)
        lines.append(f"pub const {mname}: u16 = 0x{mask:04X};")

    lines.extend(
        [
            "",
            "// `SCM_RIGHTS` FD slot bitmask carried in `payload[0]` when `FLAG_HAS_FDS` is set.",
            "// Ancillary descriptors are ordered by ascending bit index (FB0, TOUCH, STYLUS).",
        ]
    )

    fd_mask_names: list[str] = []
    fd_all = 0
    for slot in schema["fd_slots"]:
        sname = slot["name"]
        idx = int(slot["index"])
        mask = _parse_hex(slot["mask"])
        fd_all |= mask
        fd_mname = f"FD_MASK_{sname}"
        fd_mask_names.append(fd_mname)
        lines.append(f"pub const FD_SLOT_{sname}: usize = {idx};")
        lines.append(f"pub const {fd_mname}: u8 = 0x{mask:02X};")
    lines.append(f"pub const FD_MASK_ALL: u8 = 0x{fd_all:02X};")

    lines.extend(
        [
            "",
            "/// Supervisor IPC message discriminator (`msg_type` byte in wire header).",
            "#[repr(u8)]",
            "#[derive(Clone, Copy, Debug, Eq, PartialEq)]",
            "pub enum IpcMsgType {",
        ]
    )
    for m in schema["message_types"]:
        lines.append(f"    {m['rust_variant']} = {int(m['value'])},")
    lines.extend(
        [
            "}",
            "",
            "impl IpcMsgType {",
            "    pub const fn from_u8(raw: u8) -> Option<Self> {",
            "        match raw {",
        ]
    )
    for m in schema["message_types"]:
        lines.append(f"            {int(m['value'])} => Some(Self::{m['rust_variant']}),")
    lines.extend(
        [
            "            _ => None,",
            "        }",
            "    }",
            "}",
            "",
            "// Compile-time wire layout and bitmask invariants.",
            "const _: () = {",
            f"    assert!(IPC_PROTOCOL_VERSION == {version});",
            f"    assert!(IPC_HEADER_BYTES == {header_bytes});",
            f"    assert!(IPC_MAX_PAYLOAD_BYTES == {max_payload});",
            f"    assert!(IPC_MAX_FDS == {max_fds});",
            "    assert!(OFF_RESERVED + 2 == IPC_HEADER_BYTES);",
        ]
    )

    sum_u32 = " + ".join(f"({m} as u32)" for m in mask_names)
    or_u32 = " | ".join(f"({m} as u32)" for m in mask_names)
    fd_sum_u32 = " + ".join(f"({m} as u32)" for m in fd_mask_names)
    fd_or_u32 = " | ".join(f"({m} as u32)" for m in fd_mask_names)

    lines.extend(
        [
            f"    assert!(({sum_u32}) == ({or_u32}));",
            f"    assert!(({or_u32}) == 0x{combined_mask:04X});",
            f"    assert!(({fd_sum_u32}) == ({fd_or_u32}));",
            f"    assert!(({fd_or_u32}) == (FD_MASK_ALL as u32));",
            "};",
            "",
        ]
    )

    return "\n".join(lines)


def check_or_write(path: Path, expected: str, *, write: bool) -> list[str]:
    if write:
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(expected.encode("utf-8"))
        return []

    if not path.is_file():
        return [f"missing generated file: {path}"]
    actual = path.read_text(encoding="utf-8")
    if actual != expected:
        diff = "".join(
            difflib.unified_diff(
                actual.splitlines(keepends=True),
                expected.splitlines(keepends=True),
                fromfile=str(path),
                tofile=f"{path} (generated)",
            )
        )
        return [f"generated file out of date: {path}\n{diff}"]
    return []


def main(argv: list[str] | None = None) -> int:
    repo_root = Path(__file__).resolve().parent.parent
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--schema",
        type=Path,
        default=repo_root / "protocol/kipc_v2.json",
        help="Path to kipc_v2.json schema file",
    )
    parser.add_argument(
        "--c-out",
        type=Path,
        default=repo_root / "c/launcher/kindle_ipc_wire.h",
        help="Output path for generated C header",
    )
    parser.add_argument(
        "--rs-out",
        type=Path,
        default=repo_root / "crates/kindle-ipc/src/kipc_wire.rs",
        help="Output path for generated Rust module",
    )
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--write", action="store_true", help="Generate and write output files")
    mode.add_argument(
        "--check",
        action="store_true",
        help="Verify generated files on disk match the schema byte-for-byte",
    )
    args = parser.parse_args(argv)

    schema = json.loads(args.schema.read_text(encoding="utf-8"))
    validate_schema(schema)

    c_text = render_c_header(schema)
    rs_text = render_rust_module(schema)

    errors: list[str] = []
    errors.extend(check_or_write(args.c_out, c_text, write=args.write))
    errors.extend(check_or_write(args.rs_out, rs_text, write=args.write))

    if errors:
        for err in errors:
            print(f"gen_kipc: {err}", file=sys.stderr)
        return 1

    action = "wrote" if args.write else "verified"
    print(f"gen_kipc: {action} {args.c_out.name} and {args.rs_out.name} (KIPC v{schema['version']})")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
