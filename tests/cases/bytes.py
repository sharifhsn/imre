# Compare immutable bytes and binary file effects with CPython.

#--- uncaught_count
#: raises ValueError
print(bytes(-1))

#--- uncaught_overflow
#: raises OverflowError
print(bytes(9223372036854775808))

#--- uncaught_repeat
#: raises OverflowError
print(b"ab" * 9223372036854775807)

#--- gzip_nonbytes
import gzip
gzip.compress("text")  # error: native gzip compression and decompression require bytes and default options

#--- struct_dynamic_format
import struct
def f(fmt: str) -> bytes:
    return struct.pack(fmt, 1)  # error: native struct requires a literal format string
print(f("<i"))

#--- struct_wrong_type
import struct
struct.pack("h", b"x")  # error: native struct.pack requires int here

#--- struct_wrong_count
import struct
struct.pack("<II", 1)  # error: struct.pack expected 2 values after the format

#--- struct_too_many_fields
import struct
struct.Struct("257c")  # error: native struct layout exceeds 256 fields

#--- struct_huge_count
import struct
struct.calcsize("999999999999999999x")  # error: native struct repeat count exceeds 64 MiB

#--- blake2_key_type
from hashlib import blake2b
blake2b(key="text")  # error: BLAKE2 parameter conversion requires native object dispatch

#--- bytes_unicode_literal
value = b"é"  # error: SyntaxError: bytes can only contain ASCII literal characters

#--- bytes_mixed_literal
value = b"a" "b"  # error: SyntaxError: Bytes literal cannot be mixed with non-bytes literals

#--- bytes_bool_count
print(bytes(True))  # error: bytes expects an int, bytes, bytearray, integer list, or integer tuple

#--- from_bytes_order
def read(order: str) -> int:
    return int.from_bytes(b"ab", order)  # error: int.from_bytes byte order must be literal 'big' or 'little'

#--- bytes_mixed_add
print(b"a" + "b")  # error: cannot add `bytes` and `str`

#--- split_duplicate_separator
b"a".split(b"b", sep=None)  # error: multiple values for argument "sep"

#--- bytes_contains_memoryview
print(memoryview(b"a") in b"abc")  # error: memoryview requires a writable native float array

#--- shadowed_fromhex
def convert(bytes: int) -> int:
    return bytes.fromhex("41")  # error: fromhex has no fixed native implementation for these operands
print(convert(1))

#--- decode_errors
print(b"x".decode(errors="replace"))  # error: keyword arguments are unsupported for this builtin

#--- bytes_iterator_escape
value = iter(b"abc")  # error: iter requires a supported iterator

#--- bytes_default_wrong_type
def bad(value: bytes = "x") -> bytes:  # error: default requires exact type bytes, got str
    return value

#--- binary_text_write
with open("out", "wb") as stream:
    stream.write("wrong")  # error: expected bytes, got str

#--- text_bytes_write
with open("out", "w", encoding="utf-8") as stream:
    stream.write(b"wrong")  # error: expected str, got bytes

#--- binary_annotation
from typing import BinaryIO
value: BinaryIO = open("out", "w", encoding="utf-8")  # error: expected typing.BinaryIO, got typing.TextIO

#--- struct_non_native_pointer
import struct
struct.calcsize("=P")  # error: unsupported native struct format code 'P'

#--- struct_pointer_pack
import struct
struct.pack("P", 1)  # error: unsupported native struct format code 'P'

#--- from_bytes_keyword_order
print(int.from_bytes(b"ab", byteorder="native"))  # error: int.from_bytes byte order must be literal 'big' or 'little'

#--- from_bytes_duplicate_order
int.from_bytes(b"a", "big", byteorder="little")  # error: multiple values for argument "byteorder"

#--- strip_text_chars
b"a".strip("a")  # error: expected bytes, got str

#--- strip_keyword_chars
b"a".lstrip(chars=b"a")  # error: parameter "chars" is positional-only
