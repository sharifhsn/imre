"""A loop over the matches of a compiled pattern reads each match's groups as
the pattern declares them: a required group is a str."""
import re

CODING = re.compile(r"(?:en)?coding[:=]\s*([-\w.]+)")
PAIR = re.compile(r"(\w)=(\d+)")


def declared(text: str) -> str | None:
    for match in CODING.finditer(text):
        spelling = match.group(1).lower().replace("-", "_")
        return spelling
    return None


def pairs(text: str) -> list[str]:
    seen: list[str] = []
    for found in PAIR.finditer(text):
        seen.append(found.group(1).upper() + ":" + found.group(2).zfill(3))
    return seen


for line in ["# -*- coding: UTF-8 -*-", "# encoding=Latin-1", "plain"]:
    print(declared(line))
print(pairs("a=1 b=22 c=333"), pairs(""))
