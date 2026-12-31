from collections.abc import MutableMapping
from enum import Enum
from typing import Any


class Token(Enum):
    UNSET = 0


class Sheet:
    records: MutableMapping[str, Any] | None

    def __init__(self, contents: MutableMapping[str, Any] | None):
        self.records = contents

    def has(self, code: str | None) -> bool:
        return (
            code is not None
            and self.records is not None
            and code in self.records
            and self.records[code] is not Token.UNSET
        )


for sheet in [Sheet(None), Sheet({}), Sheet({"b": 2, "c": Token.UNSET})]:
    print(sheet.has(None), sheet.has("b"), sheet.has("c"), sheet.has("x"))
