def note(n: int) -> int:
    print("message", n)
    if n < 0:
        raise LookupError("before assertion")
    return n


def choose(active: bool) -> bool:
    print("test", active)
    return active


def run(active: bool, n: int) -> None:
    try:
        assert choose(active), note(n)
    except AssertionError as exc:
        print(exc, exc.args, repr(exc))
    except LookupError as exc:
        print(exc)


run(True, -1)
run(False, 4)
run(False, -1)
run(False, 1 << 100)
