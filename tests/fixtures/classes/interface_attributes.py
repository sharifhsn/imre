import abc
import os
import re
from typing import ClassVar


class Detector:
    name: str

    @abc.abstractmethod
    def score(self, os: str) -> int:
        return -1


class Desktop(Detector):
    name = "desktop"
    known = frozenset({"linux", "macos", "linux"})
    aliases: ClassVar[dict[str, str]] = {"darwin": "macos"}
    pattern = re.compile("[a-z]+")

    def score(self, os: str) -> int:
        platform = self.aliases.get(os, os)
        return sum((platform in self.known, os == platform))


print(Desktop.name, Desktop().score("darwin"), Desktop().score("linux"))
