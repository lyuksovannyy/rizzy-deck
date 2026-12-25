#!/usr/bin/env python3
"""Writes glyphs.ttf, the font "Deck Glyphs": an "m" without an outline, and nothing else.

GPUI on Linux asks the first font of a list for every character, and only then the others. A text
font has "1", "#" and "\u00a9", so with one of those in front the emojis 1\ufe0f\u20e3 and
\u00a9\ufe0f are never drawn from the emoji font. This font has nothing to offer, so that the order of
the others decides. The "m" is there because GPUI accepts no font without one.

    python3 -I crates/deck-app/src/emoji/glyphs.py
"""

import struct
from pathlib import Path

UPEM, ASCENT, DESCENT = 1000, 928, -244
FAMILY = "Deck Glyphs"


def names():
    records = {1: FAMILY, 2: "Regular", 3: "Deck Glyphs 1", 4: FAMILY, 5: "Version 1.0", 6: "DeckGlyphs"}
    text = b"".join(value.encode("utf-16-be") for value in records.values())
    table = struct.pack(">HHH", 0, len(records), 6 + 12 * len(records))
    at = 0
    for number, value in records.items():
        length = 2 * len(value)
        table += struct.pack(">HHHHHH", 3, 1, 0x409, number, length, at)
        at += length
    return table + text


def cmap():
    # Format 4: one segment for "m" and the one that ends every table.
    segments = struct.pack(">HHHHHHH", 4, 32, 0, 4, 4, 1, 0)
    segments += struct.pack(">HHH", ord("m"), 0xFFFF, 0)
    segments += struct.pack(">HH", ord("m"), 0xFFFF)
    segments += struct.pack(">HH", (1 - ord("m")) & 0xFFFF, 1)
    segments += struct.pack(">HH", 0, 0)
    return struct.pack(">HHHHI", 0, 1, 3, 1, 12) + segments


def os2():
    table = struct.pack(">HhHHH", 4, UPEM, 400, 5, 0)
    table += struct.pack(">10h", 650, 600, 0, 75, 650, 600, 0, 350, 50, 300)
    table += struct.pack(">h10B4I4s", 0, *[0] * 10, 0, 0, 0, 0, b"RIZZ")
    table += struct.pack(">HHH", 0x40, ord("m"), ord("m"))
    table += struct.pack(">hhhHH", ASCENT, DESCENT, 0, ASCENT, -DESCENT)
    return table + struct.pack(">IIhhHHH", 1, 0, 500, 700, 0, 32, 1)


def checksum(data):
    data += b"\0" * (-len(data) % 4)
    return sum(struct.unpack(f">{len(data) // 4}I", data)) & 0xFFFFFFFF


def font():
    head = struct.pack(">IIIIHHQQ", 0x10000, 0x10000, 0, 0x5F0F3CF5, 3, UPEM, 0, 0)
    head += struct.pack(">hhhhHHhhh", 0, 0, 0, 0, 0, 8, 2, 0, 0)
    hhea = struct.pack(">IhhhHhhh", 0x10000, ASCENT, DESCENT, 0, UPEM, 0, 0, 0)
    hhea += struct.pack(">hhh4hhH", 1, 0, 0, 0, 0, 0, 0, 0, 2)
    tables = {
        b"OS/2": os2(),
        b"cmap": cmap(),
        # Neither glyph has an outline, so there is nothing in the table.
        b"glyf": b"\0\0\0\0",
        b"head": head,
        b"hhea": hhea,
        b"hmtx": struct.pack(">HhHh", UPEM, 0, UPEM, 0),
        b"loca": struct.pack(">HHH", 0, 0, 0),
        b"maxp": struct.pack(">IH13H", 0x10000, 2, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0),
        b"name": names(),
        b"post": struct.pack(">IIhhIIIII", 0x30000, 0, -100, 50, 0, 0, 0, 0, 0),
    }
    out = struct.pack(">IHHHH", 0x10000, len(tables), 128, 3, 16 * len(tables) - 128)
    at = len(out) + 16 * len(tables)
    body = b""
    for tag, data in tables.items():
        out += struct.pack(">4sIII", tag, checksum(data), at + len(body), len(data))
        body += data + b"\0" * (-len(data) % 4)
    whole = bytearray(out + body)
    adjustment = (0xB1B0AFBA - checksum(bytes(whole))) & 0xFFFFFFFF
    place = whole.index(head) + 8
    whole[place : place + 4] = struct.pack(">I", adjustment)
    return bytes(whole)


if __name__ == "__main__":
    path = Path(__file__).with_name("glyphs.ttf")
    path.write_bytes(font())
    print(path, path.stat().st_size, "bytes")
