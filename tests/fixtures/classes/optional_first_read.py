"""Optional fields narrow at exactly the guarded read."""


class Token:
    def __init__(self, prefix: str | None):
        self.prefix = prefix

    def matches(self, text: str) -> bool:
        return "n" in text

    def checked(self) -> bool:
        if self.prefix is not None and "t" in self.prefix:
            return True
        return False

    def reset(self) -> bool:
        self.prefix = None
        return True

    def invalidated(self) -> bool:
        if self.prefix is not None and self.reset() and self.prefix is None:
            return True
        return False

    def require(self) -> bool:
        assert self.prefix is not None
        if self.matches(self.prefix):
            return True
        return False


for text in ("ten", "note", "unknown", ""):
    token = Token(text)
    print(token.checked(), token.require(), token.invalidated())
print(Token(None).checked())
