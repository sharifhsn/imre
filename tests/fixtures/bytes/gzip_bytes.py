import gzip
import zlib
from gzip import compress, decompress


def check(data: bytes):
    packed = gzip.compress(data)
    print(packed[:10].hex(), packed[-8:].hex())
    print(gzip.decompress(packed) == data)


def corrupt(data: bytes):
    try:
        print(decompress(data))
    except gzip.BadGzipFile as exc:
        print("bad gzip", exc)
    except EOFError as exc:
        print("truncated", exc)
    except zlib.error as exc:
        print("bad DEFLATE", exc)


check(b"")
check(b"\xff\x00data\n")
check(b"abcdef" * 100000)
print(decompress(b""))
first = compress(b"first")
second = compress(b"second")
print(decompress(first + b"\x00\x00" + second + b"\x00"))
corrupt(b"bad")
corrupt(first + b"!")
corrupt(first + second[:-1])
corrupt(first + second[:-8] + b"\0" * 8)
corrupt(first[:-4] + b"\0" * 4)
corrupt(b"\x1f\x8b\x09" + b"\0" * 7)
corrupt(first[:10] + b"\x07")
