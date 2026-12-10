from collections.abc import Generator, Iterator


def iter_slices(string: str, slice_length: int | None) -> Generator[str, None, None]:
    """Iterate over slices of a string."""
    pos = 0
    if slice_length is None or slice_length <= 0:
        slice_length = len(string)
    while pos < len(string):
        yield string[pos : pos + slice_length]
        pos += slice_length


class Response:
    def __init__(self, content: bytes, encoding: str | None) -> None:
        self.content: bytes = content
        self.encoding: str | None = encoding
        self.consumed: bool = False

    def raw_stream(self, chunk_size: int) -> Iterator[bytes]:
        pos = 0
        while pos < len(self.content):
            yield self.content[pos : pos + chunk_size]
            pos += chunk_size
        self.consumed = True

    def iter_content(self, chunk_size: int = 1, decode_unicode: bool = False) -> Iterator[str]:
        if self.consumed:
            raise RuntimeError("The content for this response was already consumed")
        chunks = self.raw_stream(chunk_size)
        if decode_unicode:
            return stream_decode_response_unicode(chunks, self)
        return latin(chunks)

    def iter_lines(self, chunk_size: int = 4, delimiter: str | None = None) -> Iterator[str]:
        pending: str | None = None
        for chunk in self.iter_content(chunk_size=chunk_size, decode_unicode=True):
            if pending is not None:
                chunk = pending + chunk
            if delimiter:
                lines = chunk.split(delimiter)
            else:
                lines = chunk.splitlines()
            if lines and lines[-1] and chunk and lines[-1][-1] == chunk[-1]:
                pending = lines.pop()
            else:
                pending = None
            yield from lines
        if pending is not None:
            yield pending


def latin(iterator: Iterator[bytes]) -> Iterator[str]:
    for item in iterator:
        yield item.decode("utf-8")


def stream_decode_response_unicode(iterator: Iterator[bytes], r: Response) -> Iterator[str]:
    """Stream decodes an iterator."""
    encoding = r.encoding
    if encoding is None:
        for item in iterator:
            yield item.decode("ascii")
        return
    for chunk in iterator:
        rv = chunk.decode("utf-8") if encoding else ""
        if rv:
            yield rv
    yield ""


def main() -> None:
    print(list(iter_slices("abcdefgh", 3)), list(iter_slices("xy", None)), list(iter_slices("", 2)))
    response = Response(b"alpha\nbeta\n\ngamma delta\nend", "utf-8")
    for line in response.iter_lines():
        print(repr(line))
    print(response.consumed)
    try:
        response.iter_content()
    except RuntimeError as error:
        print(error)
    other = Response(b"a,b,,c", None)
    print(list(other.iter_lines(chunk_size=2, delimiter=",")))
    third = Response(b"xyz", None)
    print(list(third.iter_content(2)), third.consumed)


main()
