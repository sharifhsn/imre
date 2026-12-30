def parse(line: str) -> None:
    a, b = 6, 7
    try:
        a, b = map(int, line.split())
        print(a, b)
    except ValueError as error:
        print(str(error), a, b)


for text in [
    "",
    "    ",
    "3",
    "x 4 5",
    "4 5 x",
    "4 5 6 x",
    "  -3\t +1_000\n",
    "1\x1c٢",
    "١٢٣\u3000-4",
    "12345678901234567890123456 8",
    "12345678901234567890123456 8 invalid",
]:
    parse(text)

source = "2 3 4 5"
first, *tail = map(int, source.split())
print(first, tail)
