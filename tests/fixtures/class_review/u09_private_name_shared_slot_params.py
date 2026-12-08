# The u07 shape with parameter-typed fields only: the defect predates the reviewed commits.
class Base:
    def __init__(self, token: int) -> None:
        self.__token = token

    def base_token(self) -> int:
        return self.__token


class Child(Base):
    def __init__(self, token: int) -> None:
        super().__init__(token)
        self.__token = token * 2

    def child_token(self) -> int:
        return self.__token


c = Child(1)
print(c.base_token(), c.child_token())
