class LookupFailed(Exception):
    def __init__(self, key: str, strict: bool) -> None:
        if strict:
            self.key = key
        else:
            self.key = ""
        super().__init__(key)


class MissingKey(LookupFailed):
    pass


def find(table: dict[str, int], key: str) -> int:
    if key not in table:
        raise MissingKey(key, True)
    return table[key]


print(find({"a": 1}, "a"))
