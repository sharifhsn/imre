from typing import Optional

Location = tuple[str, tuple[int, int]]
Marker = Optional[Location]


def render(value: Marker) -> str:
    if value is None:
        return "-"
    return value[0] + str(value[1][1])


print(render(None))
print(render(("chapter", (50, 2))))
