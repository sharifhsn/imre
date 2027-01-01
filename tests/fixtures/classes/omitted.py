class Method:
    @classmethod
    def open(cls, prefix: str, fn: str | None = None) -> str:
        if fn is None:
            text = prefix + "default"
        elif fn == "other":
            text = prefix + fn
        else:
            text = prefix + "?"
        return text

    @classmethod
    def combine(cls, name: str | None = None) -> str:
        if name is None:
            return "missing"
        return name

    @classmethod
    def keyword(cls, *, value: int | None = None) -> int:
        if value is None:
            return 5
        return value + 1


print(Method.open("a"))
print(Method.combine(), Method.combine("explicit"))
print(Method.keyword(), Method.keyword(value=9))
