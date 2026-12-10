"""An exception constructed with one argument declared `object`, as unittest's failureException is."""

import typing


def fmt(msg: object, std: object) -> object:
    if msg is None:
        return std
    return f"{std!s} : {msg!s}"


class Case:
    failureException: typing.ClassVar[type[Exception]] = AssertionError

    def check(self, first: str, second: str, msg: str | None = None) -> None:
        if first != second:
            raise self.failureException(fmt(msg, first + " != " + second))


def main() -> None:
    try:
        raise AssertionError(fmt(None, "a != b"))
    except AssertionError as e:
        print(e, repr(e), e.args)
    try:
        raise ValueError(fmt(None, 5))
    except ValueError as e:
        print(e, repr(e), e.args)
    try:
        raise KeyError(fmt(None, "k"))
    except KeyError as e:
        print(e, repr(e))
    for msg in (None, "note"):
        try:
            Case().check("x", "y", msg)
        except AssertionError as e:
            print("failed:", e)
    Case().check("z", "z")
    print("done")


main()
