"""`NAME: T = value` in an ordinary class body: one shared class attribute.

It is read through the class or an instance, a store through an instance shadows
it for that instance only, and a subclass may bind it again.
"""

from typing import ClassVar, Final

PORTS = {"http": 80, "https": 443}


class Connection:
    default_port: ClassVar[int] = PORTS["http"]
    scheme: str | None = None
    is_verified: bool = False
    proxy_is_verified: bool | None = None
    retries: int = 3
    label: Final[str] = "conn"
    timeout: float | None = None
    limit: int | None = None

    def __init__(self, host: str) -> None:
        self.host = host

    def connect(self, verify: bool) -> None:
        self.is_verified = verify
        self.proxy_is_verified = not verify

    def proxy_state(self) -> str:
        state = self.proxy_is_verified
        if state is None:
            return "unknown"
        return "yes" if state else "no"

    def describe(self) -> str:
        return (
            f"{self.scheme}://{self.host}:{self.default_port} "
            f"verified={self.is_verified} proxy={self.proxy_state()} "
            f"retries={self.retries}"
        )


class SecureConnection(Connection):
    default_port = PORTS["https"]
    scheme = "https"
    retries = 5
    limit = 10


def show(connection: Connection) -> None:
    print(connection.describe())
    timeout = connection.timeout
    if timeout is not None:
        print(timeout)
    limit = connection.limit
    if limit is None:
        print("unlimited")
    else:
        print(limit + 1)


plain = Connection("a.example")
other = Connection("b.example")
secure = SecureConnection("c.example")
show(plain)
show(other)
show(secure)

plain.connect(True)
secure.connect(False)
plain.timeout = 1.5
plain.retries = 0
plain.limit = 2
secure.limit = None
show(plain)
show(other)
show(secure)

print(Connection.is_verified, Connection.retries)
print(Connection.proxy_is_verified is None)
print(Connection.timeout is None)
print(Connection.default_port, SecureConnection.default_port)
print(Connection.scheme)
print(SecureConnection.scheme)
print(Connection.label, plain.label, secure.label)

Connection.retries = 7
print(plain.retries, other.retries, secure.retries, Connection.retries, SecureConnection.retries)

del plain.retries
print(plain.retries, plain.timeout is None, other.timeout is None)
if other.scheme is None:
    print("no scheme")
if secure.scheme is not None:
    print(secure.scheme.upper())
