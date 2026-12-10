"""A `T | None` field read behind an `is not None` test of the same field."""


class Info:
    def __init__(self, name: str | None, size: int | None) -> None:
        self.range = name
        self.size = size
        self.hits = 0

    def chained(self) -> bool:
        return self.range is not None and ("Emoticons" in self.range or "Pictographs" in self.range)

    def nested(self, category: str) -> bool:
        return "S" in category or (self.range is not None and "Forms" in self.range and category != "Lo")

    def method(self) -> bool:
        return self.range is not None and self.range.isupper()

    def guarded(self) -> int:
        if self.range is not None:
            return len(self.range)
        return -1

    def early(self) -> str:
        if self.range is None:
            return "none"
        self.hits = self.hits + 1
        self.hits += 1
        return self.range.upper()

    def either(self) -> bool:
        return self.range is None or self.range.startswith("P")

    def choice(self) -> int:
        return len(self.range) if self.range is not None else 0

    def both(self) -> int:
        if self.range is not None and self.size is not None:
            return len(self.range) + self.size
        return 0

    def looped(self, repeat: int) -> int:
        total = 0
        if self.size is not None:
            for _ in range(repeat):
                total += self.size
        return total

    def after_else(self) -> str:
        if self.range is None:
            label = "missing"
        else:
            label = self.range.lower()
        return label


def other(info: Info, fallback: str) -> str:
    if info.range is not None and info.range != fallback:
        return info.range + "!"
    return fallback


def scan(infos: list[Info]) -> int:
    count = 0
    for info in infos:
        if info.range is None:
            continue
        if "a" in info.range:
            count += 1
    return count


def main() -> None:
    full = Info("Punctuation Forms", 3)
    upper = Info("EMOTICONS", None)
    empty = Info(None, 7)
    for info in [full, upper, empty, Info("Emoticons and Pictographs", 0)]:
        print(info.chained(), info.nested("Sm"), info.nested("Lo"), info.method(), info.guarded())
        print(info.early(), info.either(), info.choice(), info.both(), info.looped(3), info.after_else())
        print(other(info, "EMOTICONS"), info.hits)
    print(scan([full, upper, empty]))


main()
