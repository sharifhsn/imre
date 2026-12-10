# The subclass reads `self.__token`, which is `_Child__token` and does not exist.
# CPython raises AttributeError.
class Base:
    def __init__(self) -> None:
        self.__token = 1


class Child(Base):
    def peek(self) -> int:
        return self.__token


try:
    print(Child().peek())
except AttributeError:
    print("AttributeError")
