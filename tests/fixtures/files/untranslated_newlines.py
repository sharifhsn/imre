from pathlib import Path


with open("input.txt", newline="", encoding="utf-8") as f:
    print(repr(f.readline()))
    print(repr(f.read()))
with Path("input.txt").open("r", newline="") as f:
    print(repr(list(f)))
with open("input.txt", newline=None) as f:
    print(repr(list(f)))
with open("cross-chunk.txt", "w", encoding="utf-8", newline="") as f:
    f.write("a" * 8191 + "\r\né\r\r\nx\nend\r")
with open("cross-chunk.txt", newline="") as f:
    line = f.readline()
    print(len(line))
    print(repr(line[-2:]))
    print(repr(list(f)))
with Path("cross-chunk.txt").open("r", newline="") as f:
    print(repr(f.read()[-12:]))

# An invalid byte expands to four characters before the same decoder
# window ends in CR and the first byte of a valid multibyte character.
with open("cross-chunk.txt", "wb") as raw:
    raw.write(b"\xff" + b"x" * 8189 + b"\r\xe2\x82\xac\r\n")
    raw.write(b"\xed\xa0\x80\x00\xc0\xaf\xe1\x80z\n\xf0\x9f")
with open("cross-chunk.txt", "r", encoding="utf-8", errors="backslashreplace") as f:
    data = f.read()
    print(f.encoding)
    print(repr(data[:4]), repr(data[-50:]))
print(f.errors)
with open("cross-chunk.txt", errors="backslashreplace", newline="") as f:
    print(len(f.readline()), repr(list(f)))
with open("cross-chunk.txt", newline=None, errors="backslashreplace") as f:
    print(f.readline() + f.read() == data)
