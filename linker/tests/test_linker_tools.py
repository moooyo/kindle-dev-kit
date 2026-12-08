#!/usr/bin/env python3
"""Unit tests for linker/generate_linker_script.py and linker/generate_symbol_order.py."""

from __future__ import annotations

from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import extract_mincore_trace as ext_trace  # noqa: E402
import generate_linker_script as gen_ld  # noqa: E402
import generate_symbol_order as sym_ord  # noqa: E402


class LinkerToolsTests(unittest.TestCase):
    def test_generate_linker_script_merges_shared_and_app_buckets(self) -> None:
        script = gen_ld.render_linker_script(
            {
                "app": "demo-reader",
                "hot_text_globs": ["*(.text.*_11demo_reader7startup*)"],
                "cold_text_globs": ["*(.text.*_11demo_reader6reader*)"],
                "hot_rodata_globs": ["*(.rodata.*_11demo_reader5fonts*)"],
                "cold_rodata_globs": ["*(.rodata.*_11demo_reader4demo*)"],
            }
        )
        self.assertIn("*(.text.*_20slint_backend_kindle*)", script)
        self.assertIn("*(.text.*_16kindle_hot_pages*)", script)
        self.assertIn("*(.text.*_11demo_reader7startup*)", script)
        self.assertIn("*(.text.*_7reqwest*)", script)
        self.assertIn("*(.text.*_11demo_reader6reader*)", script)
        self.assertIn("*(.rodata.cold_deferred .rodata.cold_deferred.*)", script)
        self.assertIn("*(.cold_deferred_rodata .cold_deferred_rodata.*)", script)
        self.assertIn("INSERT BEFORE .text;", script)
        self.assertIn("INSERT AFTER .rodata;", script)

    def test_slint_component_graph_prunes_cold_screens(self) -> None:
        fake_app_rs = """
        struct InnerAppWindow {
            lib: InnerLibraryScreen_root,
            reader: InnerReaderScreen_root,
        }
        struct InnerLibraryScreen_root {
            cover: InnerCoverCard,
        }
        struct InnerCoverCard {
            x: i32,
        }
        struct InnerReaderScreen_root {
            toolbar: InnerReaderToolbar,
        }
        struct InnerReaderToolbar {
            y: i32,
        }
        """
        with tempfile.TemporaryDirectory() as tmp:
            p = Path(tmp) / "app.rs"
            p.write_text(fake_app_rs, encoding="utf-8")
            hot = sym_ord.collect_hot_slint_inners(
                p,
                hot_root_prefixes=("InnerAppWindow", "InnerLibraryScreen_root"),
                cold_screen_tokens=("ReaderScreen", "ReaderToolbar"),
            )
            self.assertEqual(hot, {"InnerAppWindow", "InnerLibraryScreen_root", "InnerCoverCard"})

    def test_generate_symbol_order_packs_by_phase_and_excludes_cold(self) -> None:
        fake_map = "\n".join(
            [
                "             VMA              LMA     Size Align Out     In      Symbol",
                "           10000            10000     1000     4 .text",
                "           10000            10000      100     4         app.o:(.text._ZN7reqwest6Client3newE)",
                "           10000            10000      100     4                 reqwest::Client::new",
                "           10100            10100      100     4         app.o:(.text.sqlite3_open_v2)",
                "           10100            10100      100     4                 sqlite3_open_v2",
                "           10200            10200      100     4         app.o:(.text._ZN20slint_backend_kindle4initE)",
                "           10200            10200      100     4                 slint_backend_kindle::init",
                "           10300            10300      100     4         crt1.o:(.text._start)",
                "           10300            10300      100     4                 _start",
                "           10400            10400      100     4         app.o:(.text._ZN8fontique4loadE)",
                "           10400            10400      100     4                 fontique::load",
            ]
        )
        with tempfile.TemporaryDirectory() as tmp:
            mp = Path(tmp) / "app.map"
            mp.write_text(fake_map, encoding="utf-8")
            order = sym_ord.generate_order(mp, {"app_boot_prefixes": ["demo::boot::"]})
            self.assertEqual(
                order,
                [
                    "_start",
                    "_ZN20slint_backend_kindle4initE",
                    "_ZN8fontique4loadE",
                    "sqlite3_open_v2",
                ],
            )

    def test_build_ordered_sh_enables_icf_safe_and_passes_syntax_check(self) -> None:
        script_path = Path(__file__).resolve().parents[1] / "build-ordered.sh"
        subprocess.run(["sh", "-n", str(script_path)], check=True)
        content = script_path.read_text(encoding="utf-8")
        self.assertIn("-C link-arg=--icf=safe", content)
        self.assertIn("KINDLE_TRACE_SYMBOLS", content)

    def test_extract_mincore_trace_and_tier0_trace_ordering(self) -> None:
        # Build a minimal valid ELF32 with one executable PT_LOAD:
        # p_offset = 0x1000, p_vaddr = 0x20000, p_filesz = 0x4000
        ehdr = bytearray(52)
        ehdr[0:4] = b"\x7fELF"
        ehdr[4] = 1  # ELFCLASS32
        ehdr[5] = 1  # ELFDATA2LSB
        struct.pack_into("<I", ehdr, 28, 52)  # e_phoff
        struct.pack_into("<HH", ehdr, 42, 32, 1)  # e_phentsize, e_phnum
        phdr = struct.pack("<IIIIIIII", 1, 0x1000, 0x20000, 0x20000, 0x4000, 0x4000, 5, 0x1000)

        fake_map = "\n".join(
            [
                "             VMA              LMA     Size Align Out     In      Symbol",
                "           20000            20000     4000     4 .text",
                "           20000            20000       80     4         crt1.o:(.text._start)",
                "           20000            20000       80     4                 _start",
                "           20100            20100      100     4         app.o:(.text._ZN8fontique4load17h0123456789abcdefE)",
                "           20100            20100      100     4                 fontique::load::h0123456789abcdef",
                "           21000            21000      200     4         app.o:(.text.sqlite3_open_v2)",
                "           21000            21000      200     4                 sqlite3_open_v2",
                "           22000            22000      180     4         app.o:(.text._ZN20slint_backend_kindle4init17hfedcba9876543210E)",
                "           22000            22000      180     4                 slint_backend_kindle::init::hfedcba9876543210",
            ]
        )
        # Only page 0 (0x1000..0x2000 -> VMA 0x20000..0x21000) and page 2 (0x3000..0x4000 -> VMA 0x22000..0x23000)
        # were faulted in; sqlite3_open_v2 at VMA 0x21000 was NOT touched.
        mincore_txt = "# mincore_dump\n1000 1000\n3000 1000\n"

        with tempfile.TemporaryDirectory() as tmp:
            tdir = Path(tmp)
            elf_p = tdir / "app.elf"
            map_p = tdir / "app.map"
            mc_p = tdir / "mincore.txt"
            khot_p = tdir / "hot-pages.v1"
            elf_p.write_bytes(bytes(ehdr) + phdr)
            map_p.write_text(fake_map, encoding="utf-8")
            mc_p.write_text(mincore_txt, encoding="utf-8")

            # Also verify KHOT0001 binary parsing produces identical keys.
            khot_hdr = b"KHOT0001" + struct.pack("<QqqB3sI", 0x5000, 0, 0, 1, b"\x00\x00\x00", 2)
            khot_runs = struct.pack("<QI", 0x1000, 0x1000) + struct.pack("<QI", 0x3000, 0x1000)
            khot_p.write_bytes(khot_hdr + khot_runs)

            keys_txt, stats = ext_trace.extract_traced_symbol_keys(elf_p, map_p, mc_p)
            keys_khot, _ = ext_trace.extract_traced_symbol_keys(elf_p, map_p, khot_p)
            self.assertEqual(keys_txt, keys_khot)
            self.assertEqual(
                keys_txt,
                ["_start", "fontique::load", "slint_backend_kindle::init"],
            )
            self.assertEqual(stats["matched_bytes"], 0x80 + 0x100 + 0x180)

            # Simulate a rebuild where Rust hashes changed: Tier 0 must still match via normalized keys
            # and pack traced symbols ahead of untraced heuristic symbols (sqlite3_open_v2).
            rebuilt_map = fake_map.replace("0123456789abcdef", "aaaaaaaaaaaaaaaa").replace(
                "fedcba9876543210", "bbbbbbbbbbbbbbbb"
            )
            rebuilt_p = tdir / "rebuilt.map"
            rebuilt_p.write_text(rebuilt_map, encoding="utf-8")
            order, ostats = sym_ord.generate_order_with_stats(
                rebuilt_p, {}, trace_symbols=set(keys_txt)
            )
            self.assertEqual(
                order,
                [
                    "_start",
                    "_ZN20slint_backend_kindle4init17hbbbbbbbbbbbbbbbbE",
                    "_ZN8fontique4load17haaaaaaaaaaaaaaaaE",
                    "sqlite3_open_v2",
                ],
            )
            self.assertEqual(ostats["trace_symbols"], 3)
            self.assertEqual(ostats["trace_bytes"], 0x80 + 0x100 + 0x180)
            self.assertEqual(ostats["fallback_bytes"], 0x200)


if __name__ == "__main__":
    unittest.main()
