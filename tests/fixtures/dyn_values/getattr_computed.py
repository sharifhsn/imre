"""getattr, hasattr and setattr with names the program computes."""

from typing import Any


class Config:
    host: str
    port: int
    debug: bool

    def __init__(self) -> None:
        self.host = "localhost"
        self.port = 8080
        self.debug = False

    @property
    def address(self) -> str:
        return self.host + ":" + str(self.port)


class Limits:
    port: int
    retries: int

    def __init__(self) -> None:
        self.port = 1
        self.retries = 2


def read(value: Any, name: str) -> Any:
    return getattr(value, name)


def read_or(value: Any, name: str, fallback: Any) -> Any:
    return getattr(value, name, fallback)


def has(value: Any, name: str) -> bool:
    return hasattr(value, name)


def write(value: Any, name: str, item: Any) -> None:
    setattr(value, name, item)


def attempt(value: Any, name: str) -> None:
    try:
        print(name, read(value, name))
    except AttributeError as error:
        print("AttributeError:", error)


def attempt_write(value: Any, name: str) -> None:
    try:
        write(value, name, 1)
        print(name, "written")
    except AttributeError as error:
        print("AttributeError:", error)


config = Config()
limits = Limits()
for name in ["host", "port", "debug", "address"]:
    print(name, read(config, name))
for name in ["port", "retries", "host", "missing"]:
    print(name, has(limits, name), has(config, name), read_or(limits, name, -1))
write(config, "port", 9000)
write(config, "host", "example.org")
for name in ["port", "retries"]:
    write(limits, name, 10)
print(config.address, limits.port, limits.retries)
attempt(config, "missing")
attempt(limits, "host")
attempt(5, "missing")
attempt("text", "port")
attempt(None, "retries")
attempt_write(limits, "retries")
attempt_write(5, "port")
attempt_write(None, "retries")
print(has(5, "retries"), has("text", "host"), read_or(None, "port", "fallback"))
print(limits.retries)
