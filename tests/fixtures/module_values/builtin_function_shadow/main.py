from builtins import print as output

import library


def initialize() -> int:
    def on_error() -> None:
        print("unused")

    return 1


print("entry before", initialize())


def print(label: str) -> None:
    output("entry shadow " + label)


library.call_later()
print("entry after")
