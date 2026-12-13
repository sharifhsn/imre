from pathlib import Path

# Bare CR is data. CRLF terminates a line, even across decoder windows.
text = "a" * 8191 + "\r\nbare\r\ré\nend\r"
for file in ("first.txt", "second.txt"):
    with open(file, "wt", encoding="utf-8", newline="\n") as stream:
        stream.write(text)
    with open(file, "rt", encoding="utf-8", newline="\n") as stream:
        print(len(stream.readline()), repr(stream.readlines()))
    with open(file, "rb") as stream:
        data = stream.read()
        print(data.startswith(b"a"), data.endswith(b"\r"), data.startswith(data))
    with Path(file).open("rt", newline="\n") as stream:
        print(stream.read() == text)

print(b"".startswith(b""), b"".endswith(b"\xff"))
print(b"x\0".endswith(b"x\0y"), b"\xff\0".startswith(b"\xff"))
