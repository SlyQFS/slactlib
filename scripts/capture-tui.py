#!/usr/bin/env python3
"""Render screenshots from the same Ratatui demo frames used by the application."""
import argparse
import json
import math
import os
from pathlib import Path
import subprocess
import tempfile

from PIL import Image, ImageDraw, ImageFont

ROOT = Path(__file__).resolve().parents[1]
PALETTE = {
    "Black": "#1e1e2e", "Red": "#f38ba8", "Green": "#a6e3a1",
    "Yellow": "#f9e2af", "Blue": "#89b4fa", "Magenta": "#cba6f7",
    "Cyan": "#89dceb", "Gray": "#a6adc8", "DarkGray": "#7f849c",
    "White": "#cdd6f4", "LightCyan": "#94e2d5", "LightYellow": "#f9e2af",
}
BACKGROUND = "#1e1e2e"
FOREGROUND = "#cdd6f4"


def color(value, default):
    return default if value == "Reset" else PALETTE[value]


def font(style):
    return subprocess.check_output(
        ["fc-match", "-f", "%{file}", f"monospace:style={style}"], text=True
    ).strip()


def render(frame, output, regular, bold):
    columns, rows = frame["width"], frame["height"]
    width = math.ceil(regular.getlength("M"))
    height = 24
    pad = 18
    image = Image.new("RGB", (columns * width + pad * 2, rows * height + pad * 2), BACKGROUND)
    draw = ImageDraw.Draw(image)
    for i, (_, fg, bg, _, reverse) in enumerate(frame["cells"]):
        x, y = pad + (i % columns) * width, pad + (i // columns) * height
        background = color(fg, FOREGROUND) if reverse else color(bg, BACKGROUND)
        draw.rectangle((x, y, x + width - 1, y + height - 1), fill=background)
    for i, (symbol, fg, bg, strong, reverse) in enumerate(frame["cells"]):
        if not symbol.strip():
            continue
        x, y = pad + (i % columns) * width, pad + (i // columns) * height
        foreground = color(bg, BACKGROUND) if reverse else color(fg, FOREGROUND)
        draw.text((x, y + height // 2), symbol, font=bold if strong else regular,
                  fill=foreground, anchor="lm")
    image.save(output, optimize=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, default=ROOT / "docs/screenshots")
    args = parser.parse_args()
    args.output.mkdir(parents=True, exist_ok=True)
    regular = ImageFont.truetype(font("Regular"), 17)
    bold = ImageFont.truetype(font("Bold"), 17)
    with tempfile.TemporaryDirectory(prefix="slactlib-demo-") as directory:
        env = dict(os.environ, SLACTLIB_CAPTURE_DIR=directory)
        subprocess.run(["cargo", "test", "--locked", "--bin", "slactlib",
                        "tui::tests::export_demo_frames", "--", "--exact", "--ignored"],
                       cwd=ROOT, env=env, check=True)
        frames = sorted(Path(directory).glob("*.json"))
        if not frames:
            raise RuntimeError("Demo renderer did not produce frames")
        for path in frames:
            render(json.loads(path.read_text()), args.output / f"{path.stem}.png", regular, bold)
    print(f"Captured {len(frames)} demo screens in {args.output}")


if __name__ == "__main__":
    main()
