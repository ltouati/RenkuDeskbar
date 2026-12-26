#!/usr/bin/env python3
# Copyright 2026, RenkuOS Contributors.
# SPDX-License-Identifier: MIT
"""Generate a native BeOS/Haiku isometric HVIF vector icon for RenkuDeskbar."""

from __future__ import annotations

import pathlib
import struct

ROOT = pathlib.Path(__file__).resolve().parent.parent

STYLE_SOLID_RGBA = 1
STYLE_GRADIENT = 2
STYLE_SOLID_RGB = 3
GRAD_LINEAR = 0
GRAD_FLAG_TRANSFORM = 1 << 1
GRAD_FLAG_NO_ALPHA = 1 << 2
PATH_FLAG_CLOSED = 1 << 1
PATH_FLAG_NO_CURVES = 1 << 3
SHAPE_TYPE_PATH_SOURCE = 10
SHAPE_FLAG_HINTING = 1 << 2
SHAPE_FLAG_HAS_TRANSFORMERS = 1 << 4
TRANSFORMER_STROKE = 23


def encode_coord(val: float) -> bytes:
    val = max(-128.0, min(192.0, float(val)))
    if int(round(val * 100.0)) == int(val) * 100 and -32.0 <= val <= 95.0:
        return bytes([int(val) + 32])
    raw = int(round((val + 128.0) * 102.0))
    raw = max(0, min(0x7FFF, raw)) | 0x8000
    return bytes([(raw >> 8) & 0xFF, raw & 0xFF])


def encode_float24(val: float) -> bytes:
    if val == 0.0:
        return b"\x00\x00\x00"
    bits = struct.unpack("<I", struct.pack("<f", float(val)))[0]
    sign = (bits & 0x80000000) >> 31
    exp = ((bits & 0x7F800000) >> 23) - 127
    mant = bits & 0x007FFFFF
    if exp >= 32 or exp < -32:
        return b"\x00\x00\x00"
    short = (sign << 23) | ((exp + 32) << 17) | (mant >> 6)
    return bytes([(short >> 16) & 0xFF, (short >> 8) & 0xFF, short & 0xFF])


class HvifBuilder:
    def __init__(self) -> None:
        self.styles: list[bytes] = []
        self.paths: list[bytes] = []
        self.shapes: list[bytes] = []

    def solid(self, r: int, g: int, b: int, a: int = 255) -> int:
        if a == 255:
            self.styles.append(bytes([STYLE_SOLID_RGB, r, g, b]))
        else:
            self.styles.append(bytes([STYLE_SOLID_RGBA, r, g, b, a]))
        return len(self.styles) - 1

    def linear_gradient(self, x0: float, y0: float, x1: float, y1: float, stops: list[tuple[float, tuple[int, int, int, int]]]) -> int:
        dx, dy = x1 - x0, y1 - y0
        sx, sy = dx / 128.0, dy / 128.0
        mx, my = (x0 + x1) * 0.5, (y0 + y1) * 0.5
        has_alpha = any(c[3] < 255 for _, c in stops)
        flags = GRAD_FLAG_TRANSFORM | (0 if has_alpha else GRAD_FLAG_NO_ALPHA)
        out = bytearray([STYLE_GRADIENT, GRAD_LINEAR, flags, len(stops)])
        for val in (sx, sy, -sy, sx, mx, my):
            out.extend(encode_float24(val))
        for pos, (r, g, b, a) in stops:
            out.append(int(round(pos * 255)))
            out.extend([r, g, b] if not has_alpha else [r, g, b, a])
        self.styles.append(bytes(out))
        return len(self.styles) - 1

    def polygon(self, pts: list[tuple[float, float]]) -> int:
        out = bytearray([PATH_FLAG_CLOSED | PATH_FLAG_NO_CURVES, len(pts)])
        for x, y in pts:
            out.extend(encode_coord(x))
            out.extend(encode_coord(y))
        self.paths.append(bytes(out))
        return len(self.paths) - 1

    def fill(self, style_id: int, path_ids: list[int]) -> None:
        self.shapes.append(bytes([SHAPE_TYPE_PATH_SOURCE, style_id, len(path_ids), *path_ids, SHAPE_FLAG_HINTING]))

    def stroke(self, style_id: int, path_ids: list[int], width: float = 1.6) -> None:
        w_byte = max(0, min(255, int(round(width)) + 128))
        self.shapes.append(bytes([
            SHAPE_TYPE_PATH_SOURCE, style_id, len(path_ids), *path_ids,
            SHAPE_FLAG_HINTING | SHAPE_FLAG_HAS_TRANSFORMERS, 1,
            TRANSFORMER_STROKE, w_byte, 0x22, 4,
        ]))

    def build(self) -> bytes:
        out = bytearray(b"ncif")
        out.append(len(self.styles))
        for s in self.styles:
            out.extend(s)
        out.append(len(self.paths))
        for p in self.paths:
            out.extend(p)
        out.append(len(self.shapes))
        for sh in self.shapes:
            out.extend(sh)
        return bytes(out)


def build_deskbar_icon() -> bytes:
    b = HvifBuilder()
    shadow = b.solid(0, 0, 0, 68)
    outline = b.solid(24, 34, 48)
    screen_bg = b.linear_gradient(6.0, 8.0, 58.0, 52.0, [(0.0, (70, 128, 184, 255)), (1.0, (36, 76, 120, 255))])
    bezel = b.linear_gradient(4.0, 6.0, 60.0, 56.0, [(0.0, (232, 236, 242, 255)), (1.0, (154, 166, 180, 255))])
    bar_glass = b.linear_gradient(6.0, 40.0, 58.0, 54.0, [(0.0, (244, 247, 252, 255)), (1.0, (206, 214, 224, 255))])
    gold = b.solid(255, 203, 0)
    green = b.solid(63, 185, 80)
    blue = b.solid(51, 102, 152)
    coral = b.solid(234, 91, 72)

    b.fill(shadow, [b.polygon([(7.0, 55.0), (59.0, 55.0), (61.0, 59.0), (5.0, 59.0)])])
    frame = b.polygon([(5.0, 7.0), (59.0, 7.0), (59.0, 56.0), (5.0, 56.0)])
    b.fill(bezel, [frame])
    b.fill(screen_bg, [b.polygon([(7.0, 9.0), (57.0, 9.0), (57.0, 42.0), (7.0, 42.0)])])
    # Floating hover window preview card above the bar
    prev_tab = b.polygon([(20.0, 15.0), (35.0, 15.0), (35.0, 19.0), (20.0, 19.0)])
    prev_body = b.polygon([(20.0, 19.0), (46.0, 19.0), (46.0, 36.0), (20.0, 36.0)])
    b.fill(gold, [prev_tab])
    b.fill(b.solid(250, 252, 255), [prev_body])
    b.stroke(outline, [prev_tab, prev_body], 1.2)
    # Frosted bottom Deskbar strip with pinned icons
    bar = b.polygon([(7.0, 42.0), (57.0, 42.0), (57.0, 54.0), (7.0, 54.0)])
    b.fill(bar_glass, [bar])
    b.fill(green, [b.polygon([(10.0, 45.0), (16.0, 45.0), (16.0, 51.0), (10.0, 51.0)])])
    b.fill(gold, [b.polygon([(21.0, 45.0), (27.0, 45.0), (27.0, 51.0), (21.0, 51.0)])])
    b.fill(blue, [b.polygon([(30.0, 45.0), (36.0, 45.0), (36.0, 51.0), (30.0, 51.0)])])
    b.fill(coral, [b.polygon([(39.0, 45.0), (45.0, 45.0), (45.0, 51.0), (39.0, 51.0)])])
    b.stroke(outline, [frame, bar], 1.6)
    return b.build()


def format_rdef_hex(data: bytes) -> str:
    h = data.hex().upper()
    return "\n".join(f'\t$"{h[i : i + 64]}"' for i in range(0, len(h), 64))


def main() -> None:
    hvif = build_deskbar_icon()
    out_dir = ROOT / "packaging"
    out_dir.mkdir(parents=True, exist_ok=True)
    rdef = f'''resource app_signature "application/x-vnd.RenkuOS-Deskbar";

resource app_flags B_SINGLE_LAUNCH;

resource app_version {{
\tmajor      = 0,
\tmiddle     = 1,
\tminor      = 0,
\tvariety    = B_APPV_FINAL,
\tinternal   = 0,
\tshort_info = "RenkuDeskbar",
\tlong_info  = "RenkuDeskbar 0.1.0 - Modern Rust + GPUI Deskbar with Pinned Apps and live window previews"
}};

resource vector_icon {{
{format_rdef_hex(hvif)}
}};
'''
    (out_dir / "RenkuDeskbar.rdef").write_text(rdef, encoding="utf-8")
    print(f"[OK] Generated packaging/RenkuDeskbar.rdef ({len(hvif)} bytes HVIF)")


if __name__ == "__main__":
    main()
