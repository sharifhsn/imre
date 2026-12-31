"""Read through a sequence view without losing the concrete owner."""

from collections.abc import Sequence


class Environment:
    keys: str | Sequence[str] | None

    def __init__(self, keys: str | Sequence[str] | None = None) -> None:
        self.keys = keys

    def report(self) -> None:
        keys = self.keys
        if keys is None:
            print("unset")
            return
        if isinstance(keys, str):
            print("text", keys, bool(keys))
            return
        print(isinstance(keys, tuple), bool(keys), len(keys))
        if keys:
            print(keys[0], keys[-1])
        for key in keys:
            print(key)


def run() -> None:
    q = Environment()
    q.report()
    q.keys = ""
    q.report()
    q.keys = "APP_KEY"
    q.report()
    q.keys = ("FIRST", "SECOND")
    q.report()
    q.keys = ()
    q.report()
    values: list[str] = []
    q.keys = values
    q.report()
    values.append("ALIAS")
    q.report()


run()
