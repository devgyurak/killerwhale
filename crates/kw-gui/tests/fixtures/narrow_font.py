#!/usr/bin/env python3
"""Makes narrow.ttf, a font as "Nerd Font Mono" ones are: it says that every letter takes one cell, also Korean ones that
are drawn over two. All of its letters are filled boxes, so a picture shows where they are."""

import struct
from pathlib import Path

NAME = "Killerwhale Narrow Test"
EM, CELL, ASCENT, DESCENT = 1000, 600, 800, 200


def box(left: int, right: int) -> bytes:
    points = [(left, 0), (left, 600), (right, 600), (right, 0)]
    out = struct.pack(">hhhhh", 1, left, 0, right, 600) + struct.pack(">HH", 3, 0) + bytes([1] * 4)
    for axis in (0, 1):
        last = 0
        for point in points:
            out += struct.pack(">h", point[axis] - last)
            last = point[axis]
    return out + b"\0" * (-len(out) % 4)


# Nothing, a blank, a letter in one cell, and a letter over two.
glyphs = [b"", b"", box(100, 500), box(100, 1100)]
# The toolkit takes only fonts with an "m".
letters = {0x20: 1, ord("M"): 2, ord("m"): 2, 0xAC00: 3, 0xB098: 3}

starts = [*letters, 0xFFFF]
deltas = [(glyph - code) % 65536 for code, glyph in letters.items()] + [1]
count = len(starts)
power = 1
while power * 2 <= count:
    power *= 2
segments = struct.pack(">HHHH", count * 2, power * 2, power.bit_length() - 1, (count - power) * 2)
segments += struct.pack(f">{count}H", *starts) + b"\0\0" + struct.pack(f">{count}H", *starts)
segments += struct.pack(f">{count}H", *deltas) + b"\0\0" * count
cmap = struct.pack(">HHHHI", 0, 1, 3, 1, 12) + struct.pack(">HHH", 4, len(segments) + 6, 0) + segments

offsets = [0]
for glyph in glyphs:
    offsets.append(offsets[-1] + len(glyph))
texts = {1: NAME, 2: "Regular", 3: NAME, 4: NAME, 6: NAME.replace(" ", "")}
records, strings = b"", b""
for number, text in texts.items():
    data = text.encode("utf-16-be")
    records += struct.pack(">HHHHHH", 3, 1, 0x409, number, len(data), len(strings))
    strings += data

tables = {
    b"OS/2": struct.pack(
        ">HhHHH10hh10s4I4sHHHhhhHH2I2h3H", 4, CELL, 400, 5, 0, *[0] * 10, 0, bytes([2, 0, 5, 9] + [0] * 6),
        1, 0, 0, 0, b"TEST", 0x40, 0x20, 0xD7A3, ASCENT, -DESCENT, 0, ASCENT, DESCENT, 1, 0, 500, 700, 0, 0x20, 1
    ),
    b"cmap": cmap,
    b"glyf": b"".join(glyphs),
    b"head": struct.pack(
        ">IIIIHHqqhhhhHHhhh", 0x10000, 0x10000, 0, 0x5F0F3CF5, 3, EM, 0, 0, 0, 0, 1100, 600, 0, 8, 2, 1, 0
    ),
    b"hhea": struct.pack(">IhhhHhhhhhhhhhhhH", 0x10000, ASCENT, -DESCENT, 0, CELL, *[0] * 11, len(glyphs)),
    b"hmtx": b"".join(struct.pack(">Hh", CELL, 100 if glyph else 0) for glyph in glyphs),
    b"loca": struct.pack(f">{len(offsets)}I", *offsets),
    b"maxp": struct.pack(">IH13H", 0x10000, len(glyphs), 4, 1, 0, 0, 1, *[0] * 8),
    b"name": struct.pack(">HHH", 0, len(texts), 6 + len(records)) + records + strings,
    b"post": struct.pack(">IIhhIIIII", 0x30000, 0, -100, 50, 1, 0, 0, 0, 0),
}


def checksum(data: bytes) -> int:
    data += b"\0" * (-len(data) % 4)
    return sum(struct.unpack(f">{len(data) // 4}I", data)) % 2**32


power = 8
head = struct.pack(">IHHHH", 0x10000, len(tables), power * 16, 3, (len(tables) - power) * 16)
at, body = 12 + 16 * len(tables), b""
for tag, data in tables.items():
    head += struct.pack(">4sIII", tag, checksum(data), at + len(body), len(data))
    body += data + b"\0" * (-len(data) % 4)
font = bytearray(head + body)
place = font.index(struct.pack(">II", 0, 0x5F0F3CF5))
font[place : place + 4] = struct.pack(">I", (0xB1B0AFBA - checksum(bytes(font))) % 2**32)
Path(__file__).with_name("narrow.ttf").write_bytes(font)
