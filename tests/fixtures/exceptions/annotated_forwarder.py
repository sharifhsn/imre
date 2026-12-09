from typing import Literal

Code = Literal["too_long", "empty", "bad"]


class LabelError(UnicodeError):
    """Carries the failed rule beside the message."""

    code: str | None
    position: int | None

    def __init__(
        self,
        *args: object,
        code: Code | None = None,
        position: int | None = None,
    ) -> None:
        super().__init__(*args)
        self.code = code
        self.position = position


class BidiError(LabelError):
    """A narrower failure with the same constructor."""


class Plain(ValueError):
    def __init__(self, *args: object) -> None:
        super().__init__(*args)


def check(n: int) -> None:
    if n == 1:
        raise LabelError("bad one", code="empty", position=3)
    if n == 2:
        raise BidiError("bad two")
    if n == 3:
        raise LabelError("a", 2)
    if n == 4:
        raise BidiError(f"label {n}", code="bad")
    if n == 5:
        raise Plain("plain", n)
    if n == 6:
        raise LabelError()


for i in range(7):
    try:
        check(i)
        print("ok", i)
    except BidiError as err:
        print("bidi", err, err.code, err.position)
    except LabelError as err:
        print("label", err, err.code, err.position, err.args)
    except Plain as err:
        print("plain", err, err.args)

try:
    check(4)
except UnicodeError as err:
    print(isinstance(err, BidiError), isinstance(err, ValueError), err)

error = LabelError("kept", position=7)
print(error.position, error.code, str(error), repr(error))
try:
    raise error
except ValueError as caught:
    print(caught)
