from __future__ import annotations

from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import prepare_startup_splash  # noqa: E402


class PrepareStartupSplashTests(unittest.TestCase):
    def test_encode_decode_roundtrip_and_bounds(self) -> None:
        pixels = bytes([0, 64, 128, 192, 255, 17])
        encoded = prepare_startup_splash.encode_startup_gray(3, 2, pixels)
        self.assertEqual(len(encoded), 8 + 6)
        width, height, decoded = prepare_startup_splash.decode_startup_gray(encoded)
        self.assertEqual((width, height), (3, 2))
        self.assertEqual(decoded, pixels)

        with self.assertRaises(ValueError):
            prepare_startup_splash.encode_startup_gray(0, 2, b"")
        with self.assertRaises(ValueError):
            prepare_startup_splash.encode_startup_gray(2049, 1, b"\x00" * 2049)
        with self.assertRaises(ValueError):
            prepare_startup_splash.encode_startup_gray(1, 257, b"\x00" * 257)
        with self.assertRaises(ValueError):
            prepare_startup_splash.encode_startup_gray(2, 2, b"\x00\x00\x00")
        with self.assertRaises(ValueError):
            prepare_startup_splash.decode_startup_gray(b"\x01\x00")


if __name__ == "__main__":
    unittest.main()
