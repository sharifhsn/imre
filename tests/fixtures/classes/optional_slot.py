from __future__ import annotations


class Context:
    label: str

    def __init__(self, label: str) -> None:
        self.label = label


class Message:
    ctx: Context | None

    def __init__(self, ctx: Context | None = None) -> None:
        self.ctx = ctx


class Detailed(Message):
    ctx: Context

    def __init__(self, ctx: Context) -> None:
        super().__init__(ctx=ctx)


def clear(message: Message) -> None:
    message.ctx = None


def show(message: Detailed) -> None:
    ctx = message.ctx
    if ctx is None:
        print("cleared")
    else:
        print(ctx.label)


class Base:
    value: None | int

    def __init__(self, value: int | None) -> None:
        self.value = value


class Required(Base):
    value: int


detail = Detailed(Context("ready"))
show(detail)
clear(detail)
show(detail)
detail.ctx = Context("again")
show(detail)
print(Required(7).value, Required(None).value)
