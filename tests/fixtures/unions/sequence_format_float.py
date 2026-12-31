from typing import Sequence
def f(seq: list[float], fmt: str) -> str:
    return fmt.format(items=seq)
print(f([0.25, 12.5], "{items}"))
