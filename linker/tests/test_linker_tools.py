#!/usr/bin/env python3
"""Unit tests for linker/generate_linker_script.py and linker/generate_symbol_order.py."""

from __future__ import annotations

from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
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


if __name__ == "__main__":
    unittest.main()
