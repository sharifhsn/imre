def rows(data, width):
    lines = []
    for i in range(0, len(data), width):
        lines.append("  " + ", ".join(str(b) for b in data[i : i + width]) + ",")
    return "\n".join(lines)


def embed(data, width):
    content = "α {\n%s\n} 🚀\n" % rows(data, width)
    with open("header.txt", "w", encoding="utf-8", newline="\n") as stream:
        stream.write(content)


def show_header():
    with open("header.txt", "rb") as stream:
        print(stream.read())


data = bytearray(b"\x00\x09\x0a\x63\x64\xff\x00")
embed(data, 3)
show_header()
try:
    embed(data, 0)
except ValueError:
    # Formatting failed before the file was opened for writing.
    show_header()
embed(bytearray(b""), 3)
show_header()


def mark(data, name, position):
    print(name)
    data.append(7)
    return position


def bracketed_rows(data):
    lines = []
    lines.append(
        "[" + "é".join(str(b) for b in data[mark(data, "first", -3) : mark(data, "last", 99)]) + "]"
    )
    # This suffix mutates the input after the slice has been formatted.
    lines.append(",".join(str(b) for b in data[-3:]) + str(mark(data, "suffix", 8)))
    return "\n".join(lines)


payload = bracketed_rows(data)
saved = payload
display = "prefix %s suffix" % payload
print(display, saved, len(data))


def observed(data):
    lines = []
    lines.append(",".join(str(b) for b in data[:2]))
    alias = lines
    alias.append("extra")
    lines.append(alias[0])
    return "/".join(lines)


print(observed(data))
