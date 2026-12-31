NotImplemented = True
from typing import Any


class Base:
    def __eq__(self, other: Any) -> bool:
        if self.__class__ is not other.__class__:
            return NotImplemented
        return True


print(Base() == Base())
