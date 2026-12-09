class Scanner:
    pointer: int

    def __init__(self) -> None:
        self.pointer = 0
        self.done = False
        self.tokens: list[str] = []
        self.taken = 0

    def take(self, token: str) -> None:
        self.tokens.append(token)
        self.taken += 1
        self.done = self.taken > 1


scanner = Scanner()
scanner.take("a")
print(scanner.done, scanner.taken, scanner.pointer)
scanner.take("b")
print(scanner.done, scanner.taken, scanner.tokens)
