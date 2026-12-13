with open("bad-utf8", "wb") as raw:
    raw.write(b"\xff" + b"." * 8190 + b"\xc3\xa9\r\nnext\x80\r\xe2\x82")
with open("bad-utf8", "r", encoding="utf-8", errors="backslashreplace") as f:
    text = f.read()
    print(text[:8], repr(text[-26:]), len(text))
print(f.encoding, f.errors)
with open("bad-utf8", errors="backslashreplace", newline="") as f:
    line = f.readline()
    print(repr(line[-6:]), repr(f.read()))
with open("bad-utf8", errors="backslashreplace") as f:
    print("".join(f.readlines()) == text)
with open("bad-utf8", errors=None) as f:
    try:
        f.read()
    except UnicodeDecodeError:
        print(f.errors)
