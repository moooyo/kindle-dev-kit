#!/usr/bin/env python3
"""Config-driven pre-rasterized `.gray` startup splash asset generator.

Produces tightly packed 8-bit grayscale assets with the canonical 8-byte
little-endian `(width: u32, height: u32)` header consumed by
`slint_backend_kindle::StartupImage::from_encoded` (max 2048x256).
"""

from __future__ import annotations

import argparse
from dataclasses import dataclass
import gzip
import hashlib
import io
import json
from pathlib import Path
import struct
import sys
from typing import Iterable

FORMAT_VERSION = 1
MAX_WIDTH = 2048
MAX_HEIGHT = 256


@dataclass(frozen=True)
class SplashItemSpec:
    name: str
    text: str
    font_size: int
    padding: int = 8
    foreground: int = 0
    background: int = 255


def encode_startup_gray(width: int, height: int, pixels: bytes) -> bytes:
    """Encode a tightly packed Gray8 buffer with `<II` width/height header."""
    if width <= 0 or height <= 0 or width > MAX_WIDTH or height > MAX_HEIGHT:
        raise ValueError(
            f"Startup image dimensions {width}x{height} outside 1..={MAX_WIDTH} x 1..={MAX_HEIGHT}"
        )
    if len(pixels) != width * height:
        raise ValueError(
            f"Expected {width * height} grayscale pixels for {width}x{height}, got {len(pixels)}"
        )
    return struct.pack("<II", width, height) + pixels


def decode_startup_gray(data: bytes) -> tuple[int, int, bytes]:
    """Decode and validate an encoded `.gray` startup image."""
    if len(data) < 8:
        raise ValueError("Startup image header is missing")
    width, height = struct.unpack_from("<II", data, 0)
    pixels = data[8:]
    if width <= 0 or height <= 0 or width > MAX_WIDTH or height > MAX_HEIGHT:
        raise ValueError(f"Invalid startup image dimensions: {width}x{height}")
    if len(pixels) != width * height:
        raise ValueError("Startup image pixel payload length mismatch")
    return width, height, pixels


def render_text_to_gray(font_bytes: bytes, spec: SplashItemSpec) -> tuple[int, int, bytes]:
    """Rasterize `spec.text` into an encoded `.gray` payload using Pillow."""
    try:
        from PIL import Image, ImageDraw, ImageFont
    except ImportError as exc:
        raise RuntimeError(
            "Pillow is required to render startup splash text (install `pillow`)."
        ) from exc

    font = ImageFont.truetype(io.BytesIO(font_bytes), spec.font_size)
    probe = ImageDraw.Draw(Image.new("L", (1, 1), spec.background))
    left, top, right, bottom = probe.textbbox((0, 0), spec.text, font=font)
    width = max(1, right - left + spec.padding * 2)
    height = max(1, bottom - top + spec.padding * 2)
    if width > MAX_WIDTH or height > MAX_HEIGHT:
        raise ValueError(
            f"Rendered label {spec.name!r} ({width}x{height}) exceeds {MAX_WIDTH}x{MAX_HEIGHT}"
        )
    image = Image.new("L", (width, height), spec.background)
    draw = ImageDraw.Draw(image)
    draw.text((spec.padding - left, spec.padding - top), spec.text, fill=spec.foreground, font=font)
    raw = image.tobytes()
    return width, height, encode_startup_gray(width, height, raw)


def load_font_bytes(font_path: Path) -> bytes:
    raw = font_path.read_bytes()
    if font_path.suffix == ".gz":
        return gzip.decompress(raw)
    return raw


def build_startup_splash_assets(
    font_path: Path,
    items: Iterable[SplashItemSpec],
    output_dir: Path,
    *,
    manifest_name: str = "manifest.json",
) -> dict[str, object]:
    """Render all items, write `<name>.gray` files, and emit `manifest.json`."""
    font_bytes = load_font_bytes(font_path)
    output_dir.mkdir(parents=True, exist_ok=True)
    records: list[dict[str, object]] = []
    for spec in items:
        width, height, encoded = render_text_to_gray(font_bytes, spec)
        out_file = output_dir / f"{spec.name}.gray"
        out_file.write_bytes(encoded)
        records.append(
            {
                "file": out_file.name,
                "width": width,
                "height": height,
                "bytes": len(encoded),
                "sha256": hashlib.sha256(encoded).hexdigest(),
            }
        )
    manifest: dict[str, object] = {
        "format_version": FORMAT_VERSION,
        "font": font_path.name,
        "assets": records,
    }
    (output_dir / manifest_name).write_text(
        json.dumps(manifest, indent=2, ensure_ascii=False) + "\n", encoding="utf-8"
    )
    return manifest


def run_config(config_path: Path) -> dict[str, object]:
    cfg = json.loads(config_path.read_text(encoding="utf-8"))
    base = config_path.parent
    font_path = (base / cfg["font"]).resolve()
    output_dir = (base / cfg["output_dir"]).resolve()
    items = [
        SplashItemSpec(
            name=entry["name"],
            text=entry["text"],
            font_size=int(entry["font_size"]),
            padding=int(entry.get("padding", 8)),
            foreground=int(entry.get("foreground", 0)),
            background=int(entry.get("background", 255)),
        )
        for entry in cfg["items"]
    ]
    return build_startup_splash_assets(font_path, items, output_dir)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--config", type=Path, required=True, help="JSON splash config path")
    args = parser.parse_args(argv)
    try:
        manifest = run_config(args.config)
    except Exception as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 1
    assets = manifest.get("assets", [])
    print(f"Generated {len(assets)} startup splash .gray assets")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
