def note(n: int) -> int:
    print("message", n)
    if n < 0:
        raise LookupError("before assertion")
    return n


def choose(active: bool) -> bool:
    print("test", active)
    return active


def run(active: bool) -> None:
    n = 55
    try:
        assert choose(active), (n := note(20))
    except AssertionError as e:
        print(e.args)
    print(n)


run(True)
run(False)
