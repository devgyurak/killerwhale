#!/usr/bin/env python3
"""Draws the icon of the app: the back fin of a killer whale above the water, and the one orange that means "needs you".

Writes icon.svg and icon.png (1024 pixels) beside this file. Both come from the same shapes, because no program that
turns SVG into pixels is there on every computer.
"""

import struct
import zlib
from pathlib import Path

SIZE = 1024
SAMPLES = 8
GRAPHITE, PAPER, ORANGE = (0x1D, 0x1B, 0x18), (0xF1, 0xEC, 0xE2), (0xFF, 0x7A, 0x1A)
K = 0.5523

# M: start, L: line to, C: two control points and the end.
Shape = list[tuple[str, tuple[float, ...]]]


def rounded(left: float, top: float, right: float, bottom: float, r: float) -> Shape:
    c = r * (1 - K)
    return [
        ("M", (left + r, top)),
        ("L", (right - r, top)),
        ("C", (right - c, top, right, top + c, right, top + r)),
        ("L", (right, bottom - r)),
        ("C", (right, bottom - c, right - c, bottom, right - r, bottom)),
        ("L", (left + r, bottom)),
        ("C", (left + c, bottom, left, bottom - c, left, bottom - r)),
        ("L", (left, top + r)),
        ("C", (left, top + c, left + c, top, left + r, top)),
    ]


SHAPES: list[tuple[tuple[int, int, int], Shape]] = [
    (GRAPHITE, rounded(100, 100, 924, 924, 186)),
    (
        PAPER,
        [
            ("M", (262, 668)),
            ("C", (392, 624, 452, 470, 512, 330)),
            ("C", (532, 284, 574, 262, 604, 270)),
            ("C", (622, 276, 616, 300, 606, 330)),
            ("C", (566, 456, 588, 590, 700, 668)),
        ],
    ),
    (PAPER, rounded(214, 712, 810, 736, 12)),
    (ORANGE, rounded(690, 300, 782, 392, 46)),
]


def points(shape: Shape) -> list[tuple[float, float]]:
    out: list[tuple[float, float]] = []
    for kind, to in shape:
        if kind == "C":
            (x0, y0), (x1, y1, x2, y2, x3, y3) = out[-1], to
            for step in range(1, 33):
                t = step / 32
                a, b, c, d = (1 - t) ** 3, 3 * t * (1 - t) ** 2, 3 * t * t * (1 - t), t**3
                out.append((a * x0 + b * x1 + c * x2 + d * x3, a * y0 + b * y1 + c * y2 + d * y3))
        else:
            out.append((to[0], to[1]))
    return out


def coverage(outline: list[tuple[float, float]], y: int) -> list[float]:
    """How much of each pixel of a row lies inside."""
    row = [0.0] * SIZE
    for sample in range(SAMPLES):
        at = y + (sample + 0.5) / SAMPLES
        crossings = sorted(
            x0 + (at - y0) * (x1 - x0) / (y1 - y0)
            for (x0, y0), (x1, y1) in zip(outline, outline[1:] + outline[:1])
            if (y0 <= at) != (y1 <= at)
        )
        for start, end in zip(crossings[::2], crossings[1::2]):
            for x in range(int(start), min(int(end) + 1, SIZE)):
                row[x] += max(0.0, min(end, x + 1) - max(start, x)) / SAMPLES
    return row


def png() -> bytes:
    outlines = [(color, points(shape)) for color, shape in SHAPES]
    rows = bytearray()
    for y in range(SIZE):
        layers = [(color, coverage(outline, y)) for color, outline in outlines]
        rows.append(0)
        for x in range(SIZE):
            # The first shape is the ground, and the others lie on it.
            red, green, blue = layers[0][0]
            for color, row in layers[1:]:
                if part := row[x]:
                    red, green, blue = (o + (n - o) * part for o, n in zip((red, green, blue), color))
            rows += bytes((round(red), round(green), round(blue), round(255 * min(1.0, layers[0][1][x]))))

    def chunk(kind: bytes, data: bytes) -> bytes:
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))

    header = struct.pack(">IIBBBBB", SIZE, SIZE, 8, 6, 0, 0, 0)
    body = chunk(b"IHDR", header) + chunk(b"IDAT", zlib.compress(bytes(rows), 9)) + chunk(b"IEND", b"")
    return b"\x89PNG\r\n\x1a\n" + body


def svg() -> str:
    def path(color: tuple[int, int, int], shape: Shape) -> str:
        d = " ".join(kind + " ".join(f"{value:g}" for value in to) for kind, to in shape)
        return f'  <path fill="#{bytes(color).hex()}" d="{d} Z"/>'

    paths = "\n".join(path(color, shape) for color, shape in SHAPES)
    return f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {SIZE} {SIZE}">\n{paths}\n</svg>\n'


if __name__ == "__main__":
    here = Path(__file__).parent
    (here / "icon.svg").write_text(svg())
    (here / "icon.png").write_bytes(png())
