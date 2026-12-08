from collections.abc import Iterator


class HTTPHeaderDict:
    def __init__(self) -> None:
        self._container: dict[str, list[str]] = {}

    def add(self, key: str, val: str, combine: bool = False) -> None:
        key_lower = key.lower()
        new_vals = [key, val]
        vals = self._container.setdefault(key_lower, new_vals)
        if new_vals is not vals:
            if combine:
                vals[-1] = vals[-1] + ", " + val
            else:
                vals.append(val)

    def __iter__(self) -> Iterator[str]:
        for vals in self._container.values():
            yield vals[0]

    def iteritems(self) -> Iterator[tuple[str, str]]:
        """Iterate over all header lines, including duplicate ones."""
        for key in self:
            vals = self._container[key.lower()]
            for val in vals[1:]:
                yield vals[0], val

    def itermerged(self) -> Iterator[tuple[str, str]]:
        """Iterate over all headers, merging duplicate ones together."""
        for key in self:
            val = self._container[key.lower()]
            yield val[0], ", ".join(val[1:])

    def all_items(self) -> list[tuple[str, str]]:
        return list(self.iteritems())


headers = HTTPHeaderDict()
headers.add("Set-Cookie", "a=1")
headers.add("set-cookie", "b=2")
headers.add("Accept", "text/html")
headers.add("accept", "text/plain", combine=True)
print(list(headers))
print(headers.all_items())
print(list(headers.itermerged()))
print(dict(headers.itermerged()))
