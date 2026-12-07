"""A value typed bytes | str, narrowed with isinstance (regression: base45 on wasm32)."""

from typing import Union


def width(s: Union[bytes, str]) -> int:
    if isinstance(s, str):
        return len(s)
    elif isinstance(s, bytes):
        return len(s.decode())
    raise TypeError("no")


def main() -> None:
    payload = b"0123456789ABCDEF" * 4096
    print(width(payload[:10]))
    print(width("hello"))
    print(width(payload))
    for _ in range(3):
        print(width(payload))


main()
