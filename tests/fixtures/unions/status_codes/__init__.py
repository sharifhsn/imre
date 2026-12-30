from __future__ import annotations

from typing import Final

OK: Final = 1
FLAG: Final = True
OBSOLETE: Final = -2
TOTAL: Final = OK + 14
ALSO_OK: Final = OK
OTHER: Final = "ignore"
labels: Final[dict[int, str]] = {}
for name, item in list(globals().items()):
    if int is type(item):
        print(name, item)
        labels[item] = name
