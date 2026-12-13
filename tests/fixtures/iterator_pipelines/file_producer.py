from collections.abc import Iterator
from io import StringIO


def selected(rows: StringIO) -> Iterator[int]:
    for index, line in enumerate(rows):
        if index % 2:
            if line.strip():
                yield int(line)


def lengths(rows: StringIO) -> Iterator[int]:
    for line in rows:
        yield len(line)


def start() -> int:
    print("start")
    return 20


def main() -> None:
    rows = StringIO("skip\n12\nread by consumer\nskip\n \nskip\n30\nbad\n")
    other = StringIO("other")
    alias = rows
    line = "caller"
    index = 17
    for value in selected(rows):
        print(value)
        if value == 30:
            break
        print(alias.readline().strip())
        rows = other
    print(line)
    print(index)
    print(alias.readline().strip())
    print(rows.readline().strip())

    rows = StringIO("skip\n1\nskip\nNaN\nremaining\n")
    try:
        print(sum(selected(rows), start()))
    except ValueError as exc:
        print(str(exc))
    print(rows.readline().strip())

    rows.close()
    empty: list[int] = []
    for x, size in zip(empty, lengths(rows)):
        print(size)
    try:
        print(sum(lengths(rows), start()))
    except ValueError:
        print("closed")


main()
