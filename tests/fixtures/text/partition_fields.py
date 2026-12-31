def classify(title: str) -> str:
    text = title.lower().replace("_", "-")
    before, found, rest = text.rpartition("-")
    if found and rest in {"add", "delete", "refresh"}:
        return before
    return text


for word in ["Add", "A_Add", "PRINT_DIR_DELETE", "cache_refresh", "nope", "-add", "name-"]:
    print(repr(classify(word)))
