"""Crop a Chrome RGBA screenshot without an image-library dependency."""

import struct
import zlib


def crop(path, size):
    raw = path.read_bytes()
    offset, compressed = 8, bytearray()
    while offset < len(raw):
        length = struct.unpack_from(">I", raw, offset)[0]
        kind = raw[offset + 4:offset + 8]
        data = raw[offset + 8:offset + 8 + length]
        offset += length + 12
        if kind == b"IHDR":
            width, height, depth, color, compression, filtering, interlace = struct.unpack(">IIBBBBB", data)
        elif kind == b"IDAT":
            compressed.extend(data)
        elif kind == b"IEND":
            break
    if (depth, color, compression, filtering, interlace) != (8, 6, 0, 0, 0) or width < size or height < size:
        raise ValueError("Unsupported Chrome screenshot format or dimensions")
    pixels = zlib.decompress(compressed)
    stride = width * 4
    previous = bytearray(stride)
    output = bytearray()
    for y in range(size):
        start = y * (stride + 1)
        method = pixels[start]
        row = bytearray(pixels[start + 1:start + 1 + stride])
        for x in range(stride):
            left = row[x - 4] if x >= 4 else 0
            above = previous[x]
            upper_left = previous[x - 4] if x >= 4 else 0
            if method == 1:
                value = left
            elif method == 2:
                value = above
            elif method == 3:
                value = (left + above) // 2
            elif method == 4:
                p = left + above - upper_left
                distances = (abs(p - left), abs(p - above), abs(p - upper_left))
                value = (left, above, upper_left)[distances.index(min(distances))]
            elif method == 0:
                value = 0
            else:
                raise ValueError("Unsupported PNG filter")
            row[x] = (row[x] + value) & 255
        output.extend(b"\0" + row[:size * 4])
        previous = row

    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))

    header = struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0)
    path.write_bytes(b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header) + chunk(b"IDAT", zlib.compress(output)) + chunk(b"IEND", b""))
