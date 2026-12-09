import logging
import signal
import sys
from logging import WARNING


def configure(name: str = "app", level: int = logging.INFO, floor: int = logging.DEBUG) -> str:
    return f"{name}:{level}:{floor}"


def threshold(level=WARNING) -> int:
    return level + 1


def widest(limit: int = sys.maxunicode, stop: int = signal.SIGTERM) -> int:
    return limit + stop


class Handler:
    def __init__(self, level: int = logging.ERROR) -> None:
        self.level = level

    def accepts(self, level: int = logging.CRITICAL) -> bool:
        return level >= self.level


print(configure(), configure("x", logging.ERROR), configure(floor=5), configure(level=logging.NOTSET))
print(threshold(), threshold(1), widest(), widest(1, 2))
handler = Handler()
print(handler.level, Handler(logging.DEBUG).level, handler.accepts(), handler.accepts(logging.INFO))
