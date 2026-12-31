import typing as t
from typing import Never as Bottom, NoReturn


class Operation:
    def fail(self, message: str) -> t.NoReturn:
        print("fail", message)
        raise ValueError(message)

    def abort(self) -> NoReturn:
        raise RuntimeError("abort")


def report(mode: int) -> Bottom:
    if mode == 1:
        raise KeyError("missing")
    raise ValueError("other")


def exercise(mode: int) -> None:
    action = Operation()
    try:
        if mode == 0:
            action.fail("usage")
        elif mode == 3:
            action.abort()
        else:
            report(mode)
    except RuntimeError as error:
        print("runtime", str(error))
    except ValueError as error:
        print("bad", str(error))
    except KeyError as error:
        print("key", str(error))
    finally:
        print("cleanup")


for mode in range(4):
    exercise(mode)
