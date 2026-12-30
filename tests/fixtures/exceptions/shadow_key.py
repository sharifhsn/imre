class Tagged(Exception):
    pass


class KeyError(Tagged):
    pass


class Detail(KeyError):
    pass


def test(raised: int) -> None:
    try:
        if raised == 1:
            raise KeyError("named")
        if raised == 2:
            raise Detail("nested")
        raise Tagged("tagged")
    except KeyError as exc:
        print("custom", type(exc).__name__, str(exc))
    except Tagged as exc:
        print("tag", str(exc))


test(1)
test(2)
test(3)
