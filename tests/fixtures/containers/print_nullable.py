def show(text: str | None, number: int | None, flag: bool | None) -> None:
    print(text, number, flag)


show(None, 42, None)
show("name", None, False)
