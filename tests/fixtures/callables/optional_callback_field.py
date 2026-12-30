from typing import Callable


def upper(text: str) -> str:
    print("upper")
    return text.upper()


class Context:
    normalize: Callable[[str], str] | None

    def __init__(self, normalize: Callable[[str], str] | None) -> None:
        self.normalize = normalize


def split(text: str) -> tuple[str, str]:
    return text[:1], text[1:]


def run(text: str, ctx: Context | None) -> str:
    if ctx is None or ctx.normalize is None:
        return text
    prefix, text = split(text)
    return f"{prefix}{ctx.normalize(text)}"


def update(owner: Context, flag: bool) -> str:
    print("argument", flag)
    if flag:
        owner.normalize = upper
    else:
        owner.normalize = None
    return "MiXeD"


def fail() -> str:
    print("failed argument")
    raise ValueError("argument")


def exercise() -> None:
    ctx = Context(upper)
    print(run("-foo", ctx))
    print(run("-foo", None))
    print(ctx.normalize(update(ctx, False)))
    print(run("-foo", ctx))
    try:
        print(ctx.normalize(fail()))
    except ValueError as err:
        print(str(err))
    try:
        print(ctx.normalize(update(ctx, True)))
    except TypeError as err:
        print(str(err))
    print(run("-foo", ctx))


exercise()
