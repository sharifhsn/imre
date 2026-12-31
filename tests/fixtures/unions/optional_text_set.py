def effect(value: str | None) -> str | None:
    print("key", repr(value))
    return value


def inspect(value: str | None) -> None:
    print(effect(value) in {None, "", None})
    print(value not in {"x", "中", None, "x"})
    print(value in {"中", "four"})
    print(value in {None})
    print(value not in {"", None} and value in {"x", None})


inspect(None)
inspect("")
inspect("x")
inspect("中")
inspect("other")
print(None in {"text", None}, None not in {"text"})
print("foo" in {None, "foo"}, "bar" in {None})


def fail() -> str | None:
    print("raising key")
    raise ValueError("failed")


try:
    print(fail() in {"", None})
except ValueError as exc:
    print(str(exc))
