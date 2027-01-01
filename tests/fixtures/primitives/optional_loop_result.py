"""A named optional result can acquire a value on a guarded loop exit."""
import re

pattern = re.compile(r"(?P<item>[0-9]+)")


def find(items: list[str]) -> str | None:
    result = None
    if result is None:
        for word in items:
            if match := pattern.match(word):
                result = match["item"]
                break
    return result


print(find([]))
print(find(["hello"]))
print(find(["x", "22", "33"]))
