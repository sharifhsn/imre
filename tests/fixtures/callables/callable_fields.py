"""Callables stored in instance fields are called as values, not bound as methods."""

from typing import Callable


class Context:
    def __init__(self, name: str) -> None:
        self.name = name
        self.callbacks: list[Callable[[], None]] = []
        self.on_error: Callable[[str], str] | None = None
        self.transform: Callable[[str], str] = shout
        self.log: list[str] = []

    def call_on_close(self, f: Callable[[], None]) -> Callable[[], None]:
        self.callbacks.append(f)
        return f

    def close(self) -> None:
        for callback in self.callbacks:
            callback()
        self.callbacks = []

    def fail(self, message: str) -> str:
        if self.on_error is not None:
            return self.on_error(message)
        return f"unhandled: {self.transform(message)}"

    def forget(self, message: str) -> str:
        self.log.append("forget " + message)
        self.on_error = None
        return message

    def logger(self, prefix: str) -> Callable[[str], None]:
        def write(message: str) -> None:
            self.log.append(f"{prefix}{self.name}: {message}")

        return write


class Button:
    def __init__(self, label: str, on_click: Callable[["Button"], str]) -> None:
        self.label = label
        self.on_click = on_click
        self.clicks = 0

    def click(self) -> str:
        self.clicks += 1
        return self.on_click(self)


def shout(message: str) -> str:
    return message.upper()


def quiet(message: str) -> str:
    return message.lower()


def plain(button: Button) -> str:
    return button.label.upper()


def tagged(prefix: str) -> Callable[[Button], str]:
    def handler(button: Button) -> str:
        return f"{prefix}{button.label}#{button.clicks}"

    return handler


def main() -> None:
    context = Context("main")

    def first() -> None:
        context.log.append("first")

    def second() -> None:
        context.log.append("second " + context.name)

    context.call_on_close(first)
    context.call_on_close(second)
    write = context.logger("[")
    write("starting")
    context.close()
    context.close()
    print(context.log, len(context.callbacks))
    print(context.fail("x"))
    context.on_error = quiet
    print(context.fail("X"))
    context.on_error = None
    context.transform = quiet
    print(context.fail("X"), context.transform("ABC"))
    context.name = "renamed"
    write("still bound to the same context")
    print(context.log[-1])

    shared = tagged(">")
    buttons = [Button("ok", shared), Button("cancel", plain), Button("help", shared)]
    print([button.click() for button in buttons])
    print([button.click() for button in buttons])
    buttons[1].on_click = buttons[0].on_click
    print(buttons[1].click(), buttons[1].clicks)
    dispatch: dict[str, Callable[[], str]] = {}
    for button in buttons:
        dispatch[button.label] = button.click
    print([dispatch[key]() for key in sorted(dispatch)], [button.clicks for button in buttons])

    # The callee is read before the arguments run, and tested when it is called.
    late = Context("late")
    late.on_error = shout
    if late.on_error is not None:
        print(late.on_error(late.forget("kept")), late.on_error is None)
    late.on_error = quiet
    if late.on_error is not None:
        late.forget("")
        try:
            late.on_error(late.forget("boom"))
        except TypeError as error:
            print("TypeError:", error, late.log)


main()
