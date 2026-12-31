import re
from typing import Final


def test(text: str) -> bool:
    start: Final = "α"
    finish = "β"
    return re.compile("^" + start + ".*" + finish + "$", re.S).match(text) is not None


print(test("α\nβ"), test("α\nγ"))
