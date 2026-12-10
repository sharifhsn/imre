"""zlib corner cases: invalid wbits, input left at the end of a stream, use after the end."""
import zlib

try:
    zlib.decompress(b"x", 100)
except ValueError as error:
    print("ValueError", error)
except zlib.error as error:
    print("error", error)

try:
    zlib.decompressobj(100)
except ValueError as error:
    print("ValueError", error)
except zlib.error as error:
    print("error", error)

packed = zlib.compress(b"a" * 100)
stream = zlib.decompressobj()
head = stream.decompress(packed + b"extra", 1)
print(len(head), len(stream.unconsumed_tail) > 0, stream.unused_data, stream.eof)
rest = stream.decompress(stream.unconsumed_tail)
print(len(rest), stream.unconsumed_tail, stream.unused_data, stream.eof)
print(stream.decompress(b"more"), stream.unconsumed_tail, stream.unused_data, stream.eof)
print(stream.flush(), stream.unconsumed_tail, stream.unused_data, stream.eof)
print(stream.flush(), stream.unconsumed_tail, stream.unused_data, stream.eof)

stream = zlib.decompressobj()
print(stream.decompress(packed + b"tail") == b"a" * 100, stream.unconsumed_tail, stream.unused_data, stream.eof)
print(stream.decompress(b"more"), stream.unconsumed_tail, stream.unused_data)

stream = zlib.decompressobj()
print(len(stream.decompress(packed + b"xy", 1)))
print(len(stream.flush()), stream.unconsumed_tail, stream.unused_data, stream.eof)

stream = zlib.decompressobj()
stream.decompress(packed, 1)
stream.flush()
try:
    print(stream.decompress(b"zz"), stream.unused_data)
except zlib.error as error:
    print("error", error)
print(stream.unconsumed_tail, stream.unused_data, stream.eof)
print(stream.flush())

for level in [2**40, -(2**40)]:
    try:
        zlib.compress(b"data", level)
    except OverflowError as error:
        print("OverflowError", error)
    except zlib.error as error:
        print("error", error)
try:
    zlib.compress(b"data", 10)
except zlib.error as error:
    print("error", error)
try:
    zlib.decompress(b"x", 2**40)
except OverflowError as error:
    print("OverflowError", error)
