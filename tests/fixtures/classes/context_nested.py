from __future__ import annotations
import collections.abc as cabc
from contextlib import contextmanager
from types import TracebackType


class Resource:
    def __init__(self, suppress: bool) -> None:
        self.depth = 0
        self.suppress = suppress

    def __enter__(self) -> Resource:
        self.depth += 1
        return self

    def __exit__(
        self,
        kind: type[BaseException] | None,
        err: BaseException | None,
        tb: TracebackType | None,
    ) -> bool:
        self.depth -= 1
        print("exit", self.depth, kind is None, tb is None)
        return self.suppress

    @contextmanager
    def scope(self, cleanup: bool = True) -> cabc.Generator[Resource]:
        if not cleanup:
            self.depth += 1
        try:
            with self as rv:
                yield rv
        finally:
            if not cleanup:
                self.depth -= 1
            print("final", self.depth)


def main() -> None:
    ctx = Resource(False)
    entered = ctx.scope(False)
    print("suspended", ctx.depth)
    with entered as one:
        print(one is ctx, one.depth)
        with ctx.scope() as two:
            print(two is one, two.depth)
    print("finished", ctx.depth)
    try:
        with ctx.scope(False):
            raise RuntimeError("propagated")
    except RuntimeError as failure:
        print(str(failure))
    with Resource(True).scope() as target:
        print(target.depth)
        raise ValueError("handled")
    print("continued", ctx.depth)


main()
