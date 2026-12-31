"""Exercise real Click context nesting, deferred cleanup and re-entry."""

import sys
from click import Command, Context, get_current_context


def first() -> None:
    print("first", get_current_context(silent=True) is not None)


def second() -> None:
    print("second", get_current_context(silent=True) is not None)


def exercise(case: str) -> None:
    ctx = Context(Command("task"))
    print("before", get_current_context(silent=True) is None)
    ctx.call_on_close(first)
    try:
        with ctx.scope(cleanup=case != "deferred") as opened:
            print("entered", opened is ctx, get_current_context() is ctx)
            if case == "nested":
                with ctx.scope() as inner:
                    inner.call_on_close(second)
                    print("nested", inner is ctx, get_current_context() is ctx)
                print("active", get_current_context() is ctx)
            if case == "error":
                ctx.call_on_close(second)
                raise ValueError("body")
            print("end")
    except ValueError as error:
        print("caught", str(error))
    print("outside", get_current_context(silent=True) is None)
    ctx.close()
    if case == "reuse":
        with ctx:
            ctx.call_on_close(second)
            print("again", get_current_context() is ctx)
    print("after", get_current_context(silent=True) is None)


exercise(sys.argv[1])
