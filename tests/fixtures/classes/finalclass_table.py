from typing import Final


Phase = int
Symbol = int
Transition = tuple[Phase, Symbol]


class Scanner:
    START: Final = 0
    END: Final = 1
    FALLBACK: Final = -1
    transitions: Final[dict[Transition, Phase]] = {
        (START, 42): END,
        (START, FALLBACK): START,
        (END, 42): START,
    }

    def __init__(self) -> None:
        self.phase = self.START

    def step(self, symbol: Symbol) -> Phase:
        if (self.phase, symbol) in self.transitions:
            self.phase = self.transitions[self.phase, symbol]
        else:
            self.phase = self.transitions[self.phase, self.FALLBACK]
        return self.phase


scanner = Scanner()
for token in [1, 42, 42, 20]:
    print(scanner.step(token))
