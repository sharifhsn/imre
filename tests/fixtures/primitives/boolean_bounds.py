def maybe(text: str, step: bool | None) -> None:
    try:
        print(text[::step])
    except ValueError as error:
        print(str(error))


print([1, 2][True:], "abc"[:False], [1, 2][::True], b"a"[::True])
print("abc"[bool("x"):], (1, 2, 3)[1:])
maybe("abc", True)
maybe("abc", False)
maybe("abc", None)
