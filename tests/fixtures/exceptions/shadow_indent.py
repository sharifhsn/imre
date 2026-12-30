class Tagged(Exception):
    pass


class IndentationError(Tagged):
    pass


class Detail(IndentationError):
    pass


def test(raised: int) -> None:
    try:
        if raised == 1:
            raise IndentationError("named")
        if raised == 2:
            raise Detail("nested")
        raise Tagged("tagged")
    except IndentationError as exc:
        print("custom", type(exc).__name__, str(exc))
    except Tagged as exc:
        print("tag", str(exc))


test(1)
test(2)
test(3)
