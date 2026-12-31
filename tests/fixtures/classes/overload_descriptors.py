"""Only the last descriptor supplies the runtime binding."""

from typing import Generic, TypeVar, overload, override


T = TypeVar("T")


class Decoder(Generic[T]):
    @overload
    @classmethod
    def read(cls, value: str) -> int: ...

    @overload
    @classmethod
    def read(cls, value: bool) -> int: ...

    @classmethod
    def read(cls, value: str | bool) -> int:
        if isinstance(value, str):
            return len(value)
        return int(value)

    @overload
    @staticmethod
    def size(value: str) -> int: ...

    @overload
    @staticmethod
    def size(value: bool) -> int: ...

    @staticmethod
    def size(value: str | bool) -> int:
        if isinstance(value, str):
            return len(value) + 1
        return int(value) + 2


class Numbers(Decoder[int]):
    @overload
    @classmethod
    def read(cls, value: str) -> int: ...

    @overload
    @classmethod
    def read(cls, value: bool) -> int: ...

    @override
    @classmethod
    def read(cls, value: str | bool) -> int:
        return 42


print(Numbers.read("demo"), Numbers.read(False))
print(Decoder.read("demo"), Decoder.read(True))
print(Decoder.size("demo"), Decoder.size(False))
