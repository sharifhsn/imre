from typing import Final


class Label:
    size: Final[int] = 83


x = Label()
print(Label.size, x.size)
