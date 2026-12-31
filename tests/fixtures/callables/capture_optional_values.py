from typing import Callable


def measure(x: int | None, s: bytes | None, b: bool | None, y: float | None) -> Callable[[int], float]:
    if x is None:
        x = 9
    if s is None:
        s = b""
    if b is None:
        b = True
    if y is None:
        y = 1.5

    def sample(n: int) -> float:
        return y + x + n + len(s) if b else -y

    return sample


a = measure(None, None, None, None)
b = measure(0, b"other", False, 0.5)
print(a(1), b(2), a(3))
