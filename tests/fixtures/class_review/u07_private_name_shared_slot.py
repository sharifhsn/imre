# `self.__token` in Base is `_Base__token`; in Child it is `_Child__token`.
# They are two attributes in CPython.
class Base:
    def __init__(self) -> None:
        self.__token = 1

    def base_token(self) -> int:
        return self.__token


class Child(Base):
    def __init__(self) -> None:
        super().__init__()
        self.__token = 2

    def child_token(self) -> int:
        return self.__token


c = Child()
print(c.base_token(), c.child_token())
