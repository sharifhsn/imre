from typing import Callable


class Token:
    def __init__(self, text: str) -> None:
        self.text = text


class Word(Token):
    pass


class Duplicate(Exception):
    def __init__(self, label: str, factory: Callable[[str], Token]) -> None:
        super().__init__(label, factory)

    @property
    def factory(self) -> Callable[[str], Token]:
        return self.args[1]


def use(factory: Callable[[str], Token]) -> None:
    try:
        raise Duplicate("used", factory)
    except Duplicate as exc:
        print(str(exc), repr(exc.args))
        print(exc.factory is factory, exc.factory("sample").text)


def widened(factory: Callable[[str], Word]) -> Callable[[str], Token]:
    return factory


use(widened(Word))
use(Word)
use(Token)
