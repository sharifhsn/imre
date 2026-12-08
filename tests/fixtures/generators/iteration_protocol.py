from collections.abc import Iterator


class Headers:
    def __init__(self) -> None:
        self.container: dict[str, list[str]] = {}

    def add(self, key: str, value: str) -> None:
        self.container.setdefault(key.lower(), [key]).append(value)

    def __iter__(self) -> Iterator[str]:
        for values in self.container.values():
            yield values[0]

    def iteritems(self) -> Iterator[tuple[str, str]]:
        for key in self:
            values = self.container[key.lower()]
            for value in values[1:]:
                yield values[0], value


class View:
    def __init__(self, headers: Headers) -> None:
        self.headers: Headers = headers

    def __iter__(self) -> Iterator[tuple[str, str]]:
        return self.headers.iteritems()


headers = Headers()
headers.add("Accept", "a")
headers.add("accept", "b")
headers.add("Host", "h")
for name in headers:
    print(name)
print(list(headers))
print(", ".join(headers))
print(sorted(headers, reverse=True))
for key, value in View(headers):
    print(key, value)
view = View(headers)
print(list(view))
print([name.upper() for name in headers])
print("Host" in list(headers))


class Legacy:
    def __init__(self) -> None:
        self.rows: dict[str, int] = {"a": 1, "b": 2}
        self.names: list[str] = ["a", "b"]

    def __iter__(self) -> Iterator[str]:
        yield from self.names

    def rows_view(self) -> Iterator[tuple[str, int]]:
        yield from self.rows.items()


legacy = Legacy()
print(list(legacy), len(list(legacy.rows_view())))
for name, count in legacy.rows_view():
    print(name, count)
