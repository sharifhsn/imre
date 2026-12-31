from copy import deepcopy
from typing import Any, TypeVar

_T = TypeVar("_T", bound="Token")


class Token:
    text: str

    def __init__(self, value: str) -> None:
        self.text = value

    def __deepcopy__(self: _T, memo: Any) -> _T:
        return self.clone()

    def clone(self: _T) -> _T:
        print("token", self.text)
        return self


class Word(Token):
    def clone(self) -> "Word":
        print("word", self.text)
        return Word(self.text + "!")


class Stop(Token):
    def clone(self) -> "Stop":
        raise ValueError("stop")


def show(token: Token) -> None:
    other = deepcopy(token)
    print(token is other, other.text, isinstance(other, Word))


show(Token("blue"))
show(Word("sky"))
print(deepcopy(x=Word("ok"), memo=None).text)
try:
    show(Stop("bad"))
except ValueError as error:
    print(str(error))
