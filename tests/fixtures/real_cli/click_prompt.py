"""Exercise Click's installed prompt and choice formatting together."""

import sys

from click.termui import _build_prompt
from click.types import Choice


def check(case: str) -> None:
    if case == "plain":
        print(_build_prompt("Continue", "? "))
    elif case == "text":
        print(_build_prompt("Colour", ": ", type=Choice(["red", "青", "é"])))
    elif case == "numbers":
        print(_build_prompt("Number", ": ", True, 0, type=Choice([0, 1, 2])))
    elif case == "empty":
        print(_build_prompt("Empty", "?", type=Choice([])))
    elif case == "hidden":
        print(_build_prompt("Label", ": ", True, "café", False, Choice(["a", "b"])))
    elif case == "custom":
        print(_build_prompt("Size", ": ", "largest", 3, True, Choice([1, 2, 3])))
    elif case == "other":
        print(_build_prompt("Other", ": ", True, False, True, "anything"))
    elif case == "none":
        print(_build_prompt("Empty", ": ", True, None))
    elif case == "file":
        with open("source.py", "rb") as file:
            print(_build_prompt("Source", ": ", True, file))


check(sys.argv[1])
