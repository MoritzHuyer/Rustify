"""Zeichnet das Rustify-Zeichen "Pegel" in allen Größen: python zeichnen.py

Ein R aus den Balken einer Musikanzeige. Unter 32 Pixeln gibt es eine eigene,
gröbere Fassung mit drei statt vier Spalten, sonst verschwimmen die Lücken.
Dieselben Balken zeichnet src/brand.rs in der App.
"""
import os, struct, zlib

RUST = (217, 84, 43)
# x, y, Breite, Höhe auf einem Feld von 52 x 52
LARGE = [(0, 0, 10, 52), (14, 0, 10, 10), (14, 23, 10, 13), (28, 0, 10, 10),
         (28, 23, 10, 20), (42, 4, 10, 22), (42, 36, 10, 16)]
# dasselbe auf 12 x 12
SMALL = [(0, 0, 3, 12), (4, 0, 3, 3), (4, 5, 3, 4), (8, 1, 4, 5), (8, 8, 4, 4)]


def cover(px, py, x, y, w, h, r):
    dx = abs(px - x - w / 2) - w / 2 + r
    dy = abs(py - y - h / 2) - h / 2 + r
    d = (max(dx, 0) ** 2 + max(dy, 0) ** 2) ** .5 + min(max(dx, dy), 0) - r
    return min(max(.5 - d, 0), 1)


def draw(n, square=True):
    small = n < 32
    shapes, field = (SMALL, 12) if small else (LARGE, 52)
    glyph = round(n * (.75 if small else .6)) if square else n
    if small:
        glyph = glyph // 2 * 2 if n % 2 == 0 else glyph
    k, o = glyph / field, (n - glyph) // 2
    snap = round if n <= 64 else (lambda v: v)
    bars = []
    for x, y, w, h in shapes:
        a, b, c, d = snap(x * k), snap(y * k), snap((x + w) * k), snap((y + h) * k)
        bars.append((o + a, o + b, c - a, d - b))
    out = bytearray()
    for y in range(n):
        for x in range(n):
            c = (x + .5, y + .5)
            back = cover(*c, 0, 0, n, n, n * .21) if square else 0
            bar = max(cover(*c, *b, .6 if n <= 64 else 2 * k) for b in bars)
            if square:
                rgb = [round(RUST[i] * (1 - bar) + 255 * bar) for i in range(3)]
                out += bytes(rgb + [round(back * 255)])
            else:
                out += bytes([255, 255, 255, round(bar * 255)])
    return bytes(out)


def png(n, data):
    rows = b''.join(b'\0' + data[y * n * 4:(y + 1) * n * 4] for y in range(n))
    chunk = lambda t, d: struct.pack('>I', len(d)) + t + d + struct.pack('>I', zlib.crc32(t + d))
    head = struct.pack('>IIBBBBB', n, n, 8, 6, 0, 0, 0)
    return b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', head) + chunk(b'IDAT', zlib.compress(rows, 9)) + chunk(b'IEND', b'')


def bmp(n, data):
    head = struct.pack('<IiiHHIIiiII', 40, n, n * 2, 1, 32, 0, 0, 0, 0, 0, 0)
    pixels = b''.join(bytes((data[i + 2], data[i + 1], data[i], data[i + 3]))
                      for y in reversed(range(n)) for i in range(y * n * 4, (y + 1) * n * 4, 4))
    return head + pixels + bytes((n + 31) // 32 * 4 * n)


if __name__ == '__main__':
    os.chdir(os.path.dirname(os.path.abspath(__file__)))
    open('rustify.png', 'wb').write(png(256, draw(256)))
    open('rustify-32.png', 'wb').write(png(32, draw(32)))
    sizes = [16, 20, 24, 32, 40, 48, 64, 256]
    images = [png(n, draw(n)) if n == 256 else bmp(n, draw(n)) for n in sizes]
    offset, table = 6 + 16 * len(sizes), b''
    for n, image in zip(sizes, images):
        table += struct.pack('<BBBBHHII', n % 256, n % 256, 0, 0, 1, 32, len(image), offset)
        offset += len(image)
    open('rustify.ico', 'wb').write(struct.pack('<HHH', 0, 1, len(sizes)) + table + b''.join(images))
