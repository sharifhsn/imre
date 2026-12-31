class Sheet:
    records: dict[str, int] | None

    def __init__(self, contents: dict[str, int] | None):
        self.records = contents

    def has(self, code: str | None) -> bool:
        return (
            code is not None
            and self.records is not None
            and code in self.records
            and self.records[code] != -1
        )


for sheet in [Sheet(None), Sheet({}), Sheet({"b": 2, "c": -1})]:
    print(sheet.has(None), sheet.has("b"), sheet.has("c"), sheet.has("x"))
