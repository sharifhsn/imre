import collections.abc as cabc


def normalize(opt: str, suffix: str) -> str:
    return opt.strip().lower() + suffix


class Parser:
    def __init__(self, suffix: str) -> None:
        self.suffix = suffix

    def add(self, opts: cabc.Sequence[str]) -> list[str]:
        """Normalize spellings without mutating the input."""
        opts = [normalize(opt, self.suffix) for opt in opts]
        opts.append("done")
        return opts


parser = Parser("!")
words = [" A", "B "]
print(parser.add(words), words)
print(parser.add((" C", "D ")))
print(parser.add([]))
