#!/usr/bin/env python3
"""Render the Windows ICO at the sizes used by Explorer and window captions."""

from pathlib import Path
import struct
import subprocess
import sys
import tempfile

root = Path(__file__).resolve().parent.parent
sizes = (16, 24, 32, 48, 64, 128, 256)
images = []
with tempfile.TemporaryDirectory(prefix="local-view-ico-") as temporary:
    for size in sizes:
        png = Path(temporary) / f"{size}.png"
        subprocess.run([sys.executable, str(root / "utils/render_icon.py"),
                        str(root / "utils/local-view-mountain.svg"), str(png),
                        "--platform", "windows", "--size", str(size)], check=True)
        images.append(png.read_bytes())
    offset = 6 + 16 * len(sizes)
    entries = bytearray()
    for size, data in zip(sizes, images):
        dimension = size if size < 256 else 0
        entries.extend(struct.pack("<BBBBHHII", dimension, dimension, 0, 0, 1, 32, len(data), offset))
        offset += len(data)
    (root / "assets/icons/windows.ico").write_bytes(struct.pack("<HHH", 0, 1, len(sizes)) + entries + b"".join(images))
