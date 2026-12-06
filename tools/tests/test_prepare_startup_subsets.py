#!/usr/bin/env python3
"""Unit tests for tools/prepare_startup_subsets.py."""

from __future__ import annotations

from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import prepare_startup_subsets as subsets  # noqa: E402


class PrepareStartupSubsetsTests(unittest.TestCase):
    def test_compress_ranges_merges_contiguous_codepoints(self) -> None:
        self.assertEqual(subsets.compress_ranges([]), [])
        self.assertEqual(
            subsets.compress_ranges([0x41, 0x43, 0x42, 0x42, 0x61, 0x62, 0x4E00]),
            [[0x41, 0x43], [0x61, 0x62], [0x4E00, 0x4E00]],
        )

    def test_pinyin_frequency_ranks_picks_lowest_score_per_single_char(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tsv = Path(tmp) / "dict.tsv"
            tsv.write_text(
                "de\t的\t10\n"
                "di\t的\t50\n"
                "yi\t一\t5\n"
                "shujia\t书架\t1\n"
                "bad\t二\tnotanint\n",
                encoding="utf-8",
            )
            ranks = subsets.collect_pinyin_frequency_ranks(tsv)
            self.assertEqual(ranks, {ord("的"): 10, ord("一"): 5})

    def test_build_glyph_order_places_notdef_frame1_then_freq_then_rest(self) -> None:
        cmap = {
            ord("A"): "g_A",
            ord("书"): "g_shu",
            ord("的"): "g_de",
            ord("一"): "g_yi",
            ord("あ"): "g_kana",
            ord("罕"): "g_rare",
        }
        old_order = [".notdef", "g_rare", "g_kana", "g_yi", "g_de", "g_shu", "g_A", "g_unmapped"]
        order = subsets.build_glyph_order(
            cmap=cmap,
            old_order=old_order,
            frame1_chars="书A",
            freq_ranks={ord("的"): 20, ord("一"): 5},
            ui_codepoints={ord("罕")},
            kana_codepoints={ord("あ")},
        )
        self.assertEqual(
            order,
            [".notdef", "g_A", "g_shu", "g_yi", "g_de", "g_rare", "g_kana", "g_unmapped"],
        )

    def test_collect_codepoints_from_files(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "i18n").mkdir()
            (root / "i18n/zh.json").write_text('{"title":"漫画"}', encoding="utf-8")
            cps = subsets.collect_codepoints_from_files(root, ["i18n/*.json"])
            self.assertIn(ord("漫"), cps)
            self.assertIn(ord("画"), cps)

    def test_subset_face_signature_supports_full_charset_and_passthrough_mode(self) -> None:
        import inspect

        sig = inspect.signature(subsets.subset_face)
        self.assertIn("horizontal_desubr_freq_order", sig.parameters)
        self.assertTrue(sig.parameters["horizontal_desubr_freq_order"].default)
        self.assertIn("hinting", sig.parameters)
        self.assertIsNone(sig.parameters["hinting"].default)
        self.assertEqual(sig.parameters["frame1_chars"].default, "")
        self.assertIsNone(sig.parameters["ui_codepoints"].default)
        self.assertIsNone(sig.parameters["freq_ranks"].default)
        self.assertIsNone(sig.parameters["kana_codepoints"].default)


if __name__ == "__main__":
    unittest.main()
