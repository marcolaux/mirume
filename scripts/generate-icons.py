#!/usr/bin/env python3
"""Generate canonical multi-platform icons in packaging/icons/ from docs/icon-1024.png
and App/Mirume/Resources/Assets.xcassets/AppIcon.appiconset/.

Produces:
  - packaging/icons/mirume-{16,32,64,128,256,512,1024}.png
  - packaging/icons/mirume.ico   (Windows multi-resolution PNG-in-ICO)
  - packaging/icons/mirume.icns  (macOS multi-resolution iconset via iconutil)
"""

from __future__ import annotations

import pathlib
import shutil
import struct
import subprocess
import sys
import tempfile

ROOT = pathlib.Path(__file__).resolve().parent.parent
SRC_1024 = ROOT / "docs" / "icon-1024.png"
APPICONSET = ROOT / "App" / "Mirume" / "Resources" / "Assets.xcassets" / "AppIcon.appiconset"
OUT_DIR = ROOT / "packaging" / "icons"

PNG_SIZES = [16, 32, 64, 128, 256, 512, 1024]
ICO_SIZES = [16, 24, 32, 48, 64, 128, 256]


def resize_png(src: pathlib.Path, dst: pathlib.Path, size: int) -> None:
    if shutil.which("sips"):
        subprocess.run(
            ["sips", "-z", str(size), str(size), str(src), "--out", str(dst)],
            check=True,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        return
    raise RuntimeError("sips is required to resize PNGs on macOS")


def write_ico(png_entries: list[tuple[int, bytes]], dst: pathlib.Path) -> None:
    """Write a standard multi-image PNG-in-ICO file (supported since Windows Vista)."""
    count = len(png_entries)
    header = struct.pack("<HHH", 0, 1, count)
    offset = 6 + 16 * count
    directory = bytearray()
    payload = bytearray()
    for size, data in png_entries:
        dim = 0 if size >= 256 else size
        directory.extend(struct.pack("<BBBBHHII", dim, dim, 0, 0, 1, 32, len(data), offset))
        payload.extend(data)
        offset += len(data)
    dst.write_bytes(header + directory + payload)


def main() -> int:
    if not SRC_1024.is_file():
        print(f"error: missing source icon {SRC_1024}", file=sys.stderr)
        return 1

    OUT_DIR.mkdir(parents=True, exist_ok=True)
    shutil.copy2(SRC_1024, OUT_DIR / "mirume-1024.png")

    # Prefer hand-exported AppIcon.appiconset PNGs where exact sizes already exist.
    prebaked = {
        16: APPICONSET / "icon_16x16.png",
        32: APPICONSET / "icon_32x32.png",
        64: APPICONSET / "icon_32x32@2x.png",
        128: APPICONSET / "icon_128x128.png",
        256: APPICONSET / "icon_256x256.png",
        512: APPICONSET / "icon_512x512.png",
        1024: APPICONSET / "icon_512x512@2x.png",
    }

    for sz in PNG_SIZES:
        out = OUT_DIR / f"mirume-{sz}.png"
        src = prebaked.get(sz)
        if src and src.is_file():
            shutil.copy2(src, out)
        else:
            resize_png(SRC_1024, out, sz)

    with tempfile.TemporaryDirectory(prefix="mirume-icons-") as tmp_str:
        tmp = pathlib.Path(tmp_str)

        # Windows multi-res .ico
        ico_entries: list[tuple[int, bytes]] = []
        for sz in ICO_SIZES:
            existing = OUT_DIR / f"mirume-{sz}.png"
            if existing.is_file():
                ico_entries.append((sz, existing.read_bytes()))
            else:
                tmp_png = tmp / f"ico-{sz}.png"
                resize_png(SRC_1024, tmp_png, sz)
                ico_entries.append((sz, tmp_png.read_bytes()))
        write_ico(ico_entries, OUT_DIR / "mirume.ico")

        # macOS .icns via iconutil
        if shutil.which("iconutil"):
            iconset = tmp / "Mirume.iconset"
            iconset.mkdir()
            mapping = [
                ("icon_16x16.png", 16),
                ("icon_16x16@2x.png", 32),
                ("icon_32x32.png", 32),
                ("icon_32x32@2x.png", 64),
                ("icon_128x128.png", 128),
                ("icon_128x128@2x.png", 256),
                ("icon_256x256.png", 256),
                ("icon_256x256@2x.png", 512),
                ("icon_512x512.png", 512),
                ("icon_512x512@2x.png", 1024),
            ]
            for fname, sz in mapping:
                src = APPICONSET / fname
                if src.is_file():
                    shutil.copy2(src, iconset / fname)
                else:
                    shutil.copy2(OUT_DIR / f"mirume-{sz}.png", iconset / fname)
            subprocess.run(
                ["iconutil", "-c", "icns", str(iconset), "-o", str(OUT_DIR / "mirume.icns")],
                check=True,
            )

    print(f"Generated icons in {OUT_DIR}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
