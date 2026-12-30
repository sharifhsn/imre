"""Exercise installed Click forwarding to a function and to a command."""

import sys

from click import Command, Context, get_current_context


def label(name: str, size: int = 1, *, mark: str = "!") -> str:
    print("active", get_current_context().command.name)
    return name * size + mark


def fail() -> str:
    print("inside", get_current_context().command.name)
    raise ValueError("from callback")


def exercise(case: str) -> None:
    ctx = Context(Command("outer"))
    try:
        if case == "command":
            print(ctx.invoke(Command("inner", callback=label), "é", mark="…"))
        elif case == "no-callback":
            print(ctx.invoke(Command("empty")))
        elif case == "keyword":
            print(ctx.invoke(label, size=3, name="ab", mark="?"))
        elif case == "default":
            print(ctx.invoke(label, "c"))
        elif case == "missing":
            print(ctx.invoke(label))
        elif case == "double":
            print(ctx.invoke(label, "d", name="e"))
        elif case == "extra":
            print(ctx.invoke(label, "f", other=1))
        elif case == "error":
            print(ctx.invoke(fail))
        else:
            print(ctx.invoke(label, "雪", 2))
    except (TypeError, ValueError) as error:
        print(str(error))
    print("released", get_current_context(silent=True) is None)


exercise(sys.argv[1])
