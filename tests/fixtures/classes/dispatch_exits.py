"""Dispatch preserves each argument's effects and only joins normal results."""

from typing import Any


class Result:
    def __init__(self, n: int) -> None:
        self.n = n


class Rule:
    def find(self, n: int) -> Any | None:
        print("stopped", n)
        raise NotImplementedError("rule")


class Match(Rule):
    def find(self, n: int) -> Result | None:
        if n:
            return Result(n + 2)
        return None


class Missing(Rule):
    def find(self, n: int) -> str:
        raise ValueError(str(n))


def argument(n: int) -> int:
    print("arg", n)
    return n


def run(rule: Rule, n: int) -> None:
    try:
        found = rule.find(argument(n))
        if found is not None:
            print("match", found.n)
        else:
            print("absent")
    except NotImplementedError as exc:
        print("unsupported", str(exc))
    except ValueError as exc:
        print("error", str(exc))


run(Rule(), 3)
run(Match(), 5)
run(Missing(), 7)
run(Match(), 0)
