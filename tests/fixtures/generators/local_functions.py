from collections.abc import Generator, Iterable, Iterator


def iter_content(data: bytes, chunk_size: int, decode: bool) -> Iterator[str]:
    position = 0

    def generate() -> Generator[bytes, None, None]:
        offset = position
        try:
            while offset < len(data):
                yield data[offset : offset + chunk_size]
                offset += chunk_size
        finally:
            print("released")

    def decoded(chunks: Iterator[bytes]) -> Iterator[str]:
        for chunk in chunks:
            yield chunk.decode()

    chunks = generate()
    if decode:
        return decoded(chunks)
    return decoded(generate())


def body_chunks(lines: list[str], blocksize: int) -> list[bytes]:
    def chunk_readable() -> Iterable[bytes]:
        index = 0
        while True:
            block = lines[index : index + blocksize]
            if not block:
                break
            yield "".join(block).encode("utf-8")
            index += blocksize

    return list(chunk_readable())


def counter(limit: int) -> int:
    def numbers() -> Iterator[int]:
        for value in range(limit):
            yield value
        yield from range(2)

    total = 0
    for value in numbers():
        total += value
    first = numbers()
    return total + next(first) + sum(first)


def main() -> None:
    print(list(iter_content(b"abcdefg", 3, True)))
    stream = iter_content(b"xyz", 2, False)
    print(next(stream))
    del stream
    print(body_chunks(["a", "b", "c"], 2))
    print(counter(4))


main()
