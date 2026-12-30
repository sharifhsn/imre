from contextlib import contextmanager
from collections.abc import Iterator


class Owner:
    @contextmanager
    def __enter_scope(self, name: str) -> Iterator[None]:
        print("start", name)
        try:
            yield
        finally:
            print("finish", name)

    def run(self, name: str) -> int:
        with self.__enter_scope(name):
            return 42


print(Owner().run("body"))
