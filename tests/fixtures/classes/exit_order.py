from contextlib import ExitStack


def register(stack: ExitStack) -> ExitStack:
    print("receiver")
    stack.callback(done)
    return stack


def done() -> None:
    print("closed")


def note(n: int) -> None:
    print("arg", n)
    if n == 4:
        raise ValueError("argument")


def run() -> None:
    stack = ExitStack()
    print(register(stack).__exit__(note(1), note(2), note(3)))
    try:
        register(stack).__exit__(note(3), note(4), note(5))
    except ValueError as bad:
        print(str(bad))
    stack.close()


run()
