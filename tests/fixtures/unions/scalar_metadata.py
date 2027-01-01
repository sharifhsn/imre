"""Reading builtin class metadata keeps receiver effects and exceptions."""


def observe(x: str | bytes) -> str | bytes:
    print("observed", x)
    return x


def scalar(x: str | bytes) -> None:
    print(observe(x).__class__.__name__)
    print(x.__class__.__qualname__, x.__class__.__module__)


def maybe(x: int | None) -> None:
    print(x.__class__.__name__, x.__class__.__qualname__, x.__class__.__module__)


def fail() -> int:
    raise ValueError("see me")


scalar("a")
scalar(b"b")
maybe(42)
maybe(None)
print(False.__class__.__name__, (1.5).__class__.__name__)
try:
    print(fail().__class__.__name__)
except ValueError as e:
    print(str(e))
