from collections.abc import Generator, Iterator


class Response:
    def __init__(self, data: bytes) -> None:
        self.data: bytes = data
        self.position: int = 0
        self.closed: bool = False

    def read(self, amount: int) -> bytes:
        chunk = self.data[self.position : self.position + amount]
        self.position += amount
        return chunk

    def stream(self, amount: int) -> Generator[bytes, None, None]:
        while True:
            chunk = self.read(amount)
            if not chunk:
                break
            yield chunk
        self.closed = True

    def iter_lines(self, amount: int) -> Iterator[str]:
        pending = ""
        for chunk in self.stream(amount):
            pending += chunk.decode()
            while "\n" in pending:
                line, pending = pending.split("\n", 1)
                yield line
        if pending:
            yield pending

    def numbered(self, amount: int, start: int = 1) -> Iterator[tuple[int, str]]:
        number = start
        for line in self.iter_lines(amount):
            yield number, line
            number += 1


class Batches:
    def __init__(self, size: int) -> None:
        self.size: int = size
        self.made: int = 0

    def split(self, items: list[int]) -> Iterator[list[int]]:
        batch: list[int] = []
        for item in items:
            batch.append(item)
            if len(batch) == self.size:
                self.made += 1
                yield batch
                batch = []
        if batch:
            self.made += 1
            yield batch


response = Response(b"ab\ncdef\n\ngh")
for line in response.iter_lines(3):
    print(line)
print(response.closed, response.position)
response = Response(b"one\ntwo\nthree")
lines = response.numbered(2, start=10)
print(next(lines))
print(response.closed)
print(list(lines))
print(response.closed)
stream = Response(b"abcdef").stream(4)
print(next(stream), next(stream), next(stream, b"end"))
batches = Batches(2)
print(batches.made)
for batch in batches.split([1, 2, 3, 4, 5]):
    print(batch, batches.made)
split = batches.split([9])
print(batches.made)
print(list(split))
print(batches.made)
