"""The regex error spellings share one exception class."""

import re
from re import PatternError as InvalidPattern


def check(reversed_names: bool) -> None:
    try:
        if reversed_names:
            raise re.error("wrong range")
        raise InvalidPattern("unclosed")
    except re.PatternError as error:
        print(str(error))


check(True)
check(False)
try:
    raise re.PatternError("invalid")
except ValueError:
    print("not a value error")
except re.error as exc:
    print(str(exc))
try:
    raise ValueError("other")
except re.error:
    print("not a pattern error")
except Exception as other:
    print(str(other))
