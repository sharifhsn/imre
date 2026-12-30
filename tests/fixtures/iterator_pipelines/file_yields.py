from collections.abc import Iterator
from io import StringIO


def lines(source: StringIO) -> Iterator[str]:
    for line in source:
        if line.startswith("k"):
            yield line
        else:
            yield "*"
    else:  # noqa: PLW0120 - exhaustion is the behavior under test
        yield "end"


def tag(source: StringIO) -> Iterator[str]:
    for line in source:
        if line.startswith("k"):
            yield line
        else:
            yield "?"


def more(source: StringIO) -> Iterator[str]:
    for line in source:
        yield line
    else:  # noqa: PLW0120 - exhaustion is the behavior under test
        yield "!"


for s in lines(StringIO("keep\nother\nlast")):
    print(s)
for s in tag(StringIO("keep\nother\nlast")):
    print(s)
for s in more(StringIO("keep\nother\nlast")):
    print(s)
