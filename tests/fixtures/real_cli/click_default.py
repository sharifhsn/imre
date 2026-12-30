"""Read values and callbacks from an installed Click Context."""

import sys
from typing import Any

from click import Command, Context
from click._utils import UNSET


def count() -> int:
    print("called count")
    return 42


def title() -> str:
    print("called title")
    return "snow 雪"


def problem() -> Any:
    print("called problem")
    raise ValueError("provider failed")


def exercise(case: str) -> None:
    command = Command("report")
    defaults: dict[str, Any] = {
        "scalar": 0,
        "blank": "",
        "none": None,
        "unset": UNSET,
        "quantity": count,
        "title": title,
        "error": problem,
    }
    if case == "empty":
        print(Context(command).lookup_default("quantity"))
        return
    ctx = Context(command, default_map=defaults)
    if case == "disabled":
        saved = ctx.lookup_default("title", call=False)
        print(callable(saved), saved is title)
    elif case == "replacement":
        print(ctx.lookup_default("quantity"))
        defaults["quantity"] = title
        print(ctx.lookup_default("quantity"))
        del defaults["quantity"]
        print(ctx.lookup_default("quantity"))
    elif case == "error":
        try:
            print(ctx.lookup_default(case))
        except ValueError as error:
            print(str(error))
        print(ctx.lookup_default("title"))
    else:
        print(ctx.lookup_default(case))


exercise(sys.argv[1])
