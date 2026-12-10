"""`is not None` tests of class data read through an instance, and of ordinary fields, at a call site."""


class Connection:
    timeout: float | None = None
    scheme: str | None = None
    retries: int | None = 3

    def __init__(self, host: str | None) -> None:
        self.host = host

    def set_timeout(self, value: float | None) -> None:
        self.timeout = value

    def describe(self) -> str:
        if self.scheme is not None and self.host is not None:
            return self.scheme + "://" + self.host
        return "unset"

    def budget(self) -> float:
        if self.timeout is None or self.retries is None:
            return 0.0
        return self.timeout * self.retries


def report(c: Connection) -> None:
    if c.timeout is not None:
        print(c.timeout)
        print(c.timeout + 0.5, round(c.timeout))
    else:
        print("no timeout")
    if c.host is not None:
        print(c.host.upper(), len(c.host))
    print(c.retries is not None and c.retries > 2, c.describe(), c.budget())


def main() -> None:
    first = Connection("example.org")
    report(first)
    first.set_timeout(2.5)
    first.scheme = "https"
    report(first)
    second = Connection(None)
    second.retries = None
    report(second)
    Connection.timeout = 1.25
    report(second)
    report(first)


main()
