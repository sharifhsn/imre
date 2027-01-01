"""A single typed slot may have multiple producers at a loop back edge."""
from pathlib import Path


def parents(path: Path) -> None:
    missing = []
    while True:
        try:
            parent = path.parent
            if path != parent:
                raise FileNotFoundError()
        except FileNotFoundError:
            missing.append(path)
            path = path.parent
        else:
            break
    for part in reversed(missing):
        print(str(part))


def roundtrip(first: bytes, alt: bytes, n: int) -> None:
    history = []
    while n > 0:
        history.append(first)
        if n % 2:
            first = alt
        else:
            first = b""
        n -= 1
    print(history)


parents(Path("/one/β/three"))
parents(Path("/"))
roundtrip(b"a", b"\xff", 4)
