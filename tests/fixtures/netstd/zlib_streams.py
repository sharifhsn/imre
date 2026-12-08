"""zlib one-shot calls and decompression objects, as HTTP content decoding uses them."""
import zlib

text = b"The quick brown fox jumps over the lazy dog. " * 40
packed = zlib.compress(text)
print(len(packed) < len(text), zlib.decompress(packed) == text)
print(len(zlib.compress(b"")) > 0, zlib.decompress(zlib.compress(b"")))
print(zlib.decompress(zlib.compress(text, 9)) == text, zlib.decompress(zlib.compress(text, 0)) == text)
raw = zlib.compress(text, 6, -15)
print(zlib.decompress(raw, -15) == text, zlib.decompress(raw, wbits=-zlib.MAX_WBITS) == text)
gzipped = zlib.compress(text, 6, 31)
print(gzipped[:2], zlib.decompress(gzipped, 31) == text, zlib.decompress(gzipped, 47) == text)
print(zlib.decompress(packed, 47) == text, zlib.decompress(packed, 15, 64) == text)

for label, data in [("truncated", packed[:20]), ("garbage", b"not a zlib stream"), ("empty", b"")]:
    try:
        zlib.decompress(data)
    except zlib.error as error:
        print(label, "zlib.error", error)

decoder = zlib.decompressobj()
pieces = b""
for start in range(0, len(packed), 7):
    pieces += decoder.decompress(packed[start : start + 7])
pieces += decoder.flush()
print(pieces == text, decoder.eof, decoder.unused_data, decoder.unconsumed_tail)

decoder = zlib.decompressobj(16 + zlib.MAX_WBITS)
first = decoder.decompress(gzipped, 100)
print(len(first), decoder.eof, len(decoder.unconsumed_tail) > 0, decoder.unused_data)
rest = b""
while not decoder.eof:
    rest += decoder.decompress(decoder.unconsumed_tail, 512)
print(first + rest == text, decoder.eof, decoder.unconsumed_tail, decoder.flush())

decoder = zlib.decompressobj(-zlib.MAX_WBITS)
print(decoder.decompress(raw + b"trailing") == text, decoder.eof, decoder.unused_data)
print(decoder.decompress(b"more"), decoder.unused_data, decoder.flush())

decoder = zlib.decompressobj(wbits=zlib.MAX_WBITS | 32)
head = decoder.decompress(gzipped[:30])
print(text[: len(head)] == head, decoder.eof)
print(head + decoder.decompress(gzipped[30:]) == text, decoder.eof)

decoder = zlib.decompressobj()
print(decoder.decompress(b""), decoder.eof, decoder.flush(), decoder.eof)
try:
    decoder.decompress(b"garbage in")
except zlib.error as error:
    print("zlib.error", error)
try:
    zlib.decompressobj().decompress(packed, -1)
except ValueError as error:
    print("ValueError", error)
try:
    zlib.decompressobj().flush(0)
except ValueError as error:
    print("ValueError", error)
print(zlib.adler32(text), zlib.MAX_WBITS)
