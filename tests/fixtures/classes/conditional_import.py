class Matcher:
    selected: bool

    def __init__(self, pattern: str | None, name: str) -> None:
        if pattern is not None:
            import fnmatch as names

            self.selected = names.fnmatchcase(name, pattern)
        else:
            self.selected = True


print(Matcher("*.py", "a.py").selected)
print(Matcher("*.py", "a.txt").selected)
print(Matcher(None, "a.txt").selected)
