import typing as t


class Proxy:
    def __init__(self, target: t.IO[t.Any]) -> None:
        self.target = target
        self.closed = False

    def __getattr__(self, name: str) -> t.Any:
        return getattr(self.target, name)

    def close(self, marker: bool = False) -> None:
        if not self.closed:
            print("closing", marker)
            self.target.close()
            self.closed = True


class Another:
    def __init__(self, f: t.IO[t.Any]) -> None:
        self.closed = False
        self.label = "another"
        self.stream = f

    def __getattr__(self, name: str) -> t.Any:
        return getattr(self.stream, name)

    def close(self) -> None:
        print(self.label)
        self.stream.close()
        self.closed = True


def choose(proxy: int, mode: str) -> tuple[t.IO[t.Any], bool]:
    f = open("sample", mode)
    if not proxy:
        return f, True
    if proxy == 2:
        other = Another(f)
        return t.cast(t.IO[t.Any], other), True
    item = Proxy(f)
    return t.cast(t.IO[t.Any], item), True


def main(proxy: int) -> None:
    f, close = choose(proxy, "w")
    print(isinstance(f, Proxy), isinstance(f, Another))
    print(close, f.writable(), f.readable(), f.closed)
    print(f.write("hello"))
    f.close()
    print(f.closed)


main(0)
main(1)
main(2)
