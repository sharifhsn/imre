from typing import Any


def run(flag: bool) -> None:
    left: dict[str, Any] = {"y": "here"}
    right: dict[str, Any] = {"y": "there"}
    selected = right if flag else left
    selected["y"] = 100
    print(left["y"], right["y"])


run(True)
run(False)
