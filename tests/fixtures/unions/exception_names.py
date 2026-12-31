class CustomError(ValueError):
    pass


def name(exc: Exception) -> str:
    return type(exc).__name__


def run(which: int) -> None:
    try:
        if which == 0:
            raise CustomError("source")
        if which == 1:
            raise KeyError("key")
        if which == 2:
            raise IndexError("index")
        int("bad")
    except Exception as exc:
        print(type(exc).__name__, name(exc))


for i in range(4):
    run(i)


def nested() -> None:
    try:
        raise KeyError("outside")
    except LookupError as outer:
        try:
            raise ArithmeticError("inside")
        except Exception as inner:
            print(type(outer).__name__, type(inner).__name__)
        print(type(outer).__name__)


nested()
