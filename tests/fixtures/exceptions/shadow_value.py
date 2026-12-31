class Tagged(Exception):
    pass


class ValueError(Tagged):
    pass


class Detail(ValueError):
    pass


def test(raised: int) -> None:
    try:
        if raised == 1:
            raise ValueError("named")
        if raised == 2:
            raise Detail("nested")
        raise Tagged("tagged")
    except ValueError as exc:
        print("custom", type(exc).__name__, str(exc))
    except Tagged as exc:
        print("tag", str(exc))


test(1)
test(2)
test(3)
