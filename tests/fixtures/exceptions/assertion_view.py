def show(x: int | None) -> None:
    try:
        assert x is None, x
        print("null")
    except AssertionError as err:
        print(err.args)


show(None)
show(0)
show(-3)
