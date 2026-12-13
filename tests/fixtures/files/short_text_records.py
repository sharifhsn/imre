from typing import TextIO


def projected(stream: TextIO) -> None:
    for line in stream:
        if line.startswith("r "):
            fields = line.split()
            try:
                print(f"{int(fields[1])} {int(fields[2])}")
            except ValueError:
                print("bad number")
            except IndexError:
                print("missing number")
        elif line.endswith("é\n"):
            print("suffix")
        elif not line.startswith("padding"):
            print("other")


def saved_lines(stream: TextIO) -> None:
    first = stream.readline()
    alias = first
    following = stream.readline()
    stream.close()
    try:
        first = stream.readline()
    except ValueError:
        print(alias.startswith("old "))
        print(first.endswith("é\n"))
        print(following.startswith("new "))


def saved_fields(stream: TextIO) -> None:
    line = stream.readline()
    fields = line.split()
    line = stream.readline()
    print(int(fields[0]), int(fields[1]), line.startswith("new"))


def trimmed(stream: TextIO) -> None:
    for line in stream:
        text = line.strip()
        print(len(text), text[:4])


def trimmed_alias(stream: TextIO) -> None:
    first = stream.readline()
    saved = first
    first = stream.readline()
    stream.close()
    try:
        first = stream.readline()
    except ValueError:
        print(saved.rstrip(), first.rstrip())


with open("records.txt", "w", encoding="utf-8") as out:
    out.write("padding" + "x" * 8178 + "\r\n")
    out.write("r 1 20\rr 12345678 9\nr 1234567890123456789012 3\n")
    out.write("r +12\u2003-4\nr 1_000\t٣\nr one 2\nr 1\n\né\r\n")
    out.write("r 71 82")
with open("records.txt", encoding="utf-8") as inp:
    projected(inp)

for size in [0, 14, 16, 22, 24, 30, 8200, 131073]:
    with open("old-line.txt", "w", encoding="utf-8") as out:
        out.write("old " + "x" * size + "é\nnew 1\n")
    with open("old-line.txt", encoding="utf-8") as inp:
        saved_lines(inp)

with open("fields.txt", "w", encoding="utf-8") as out:
    out.write("7 ٣\nnew\n8 12345678901234567890123456\nnew\n")
with open("fields.txt", encoding="utf-8") as inp:
    saved_fields(inp)
    saved_fields(inp)

with open("trimmed.txt", "w", encoding="utf-8") as out:
    out.write("\u2003é \t\r\n \n\n" + "z" * 131073 + "\nlast")
with open("trimmed.txt", encoding="utf-8") as inp:
    trimmed(inp)
with open("trimmed.txt", encoding="utf-8") as inp:
    trimmed_alias(inp)
