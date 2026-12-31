from typing import Final


class Formatter:
    __name__: Final = "callable"

    def names(self) -> None:
        print(self.__name__, self.__class__.__name__)


class Wrapped(Formatter):
    pass


class Handler:
    __name__ = "report"


def show(item: Formatter) -> None:
    item.names()
    print(item.__name__, item.__class__.__name__)


show(Formatter())
show(Wrapped())
print(Formatter.__name__, Wrapped.__name__)
print(Handler.__name__, Handler().__name__, Handler().__class__.__name__)
