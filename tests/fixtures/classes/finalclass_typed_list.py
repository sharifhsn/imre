from typing import Final


class Label:
    size: Final[list[int]] = [1,2]


x = Label()
print(Label.size, x.size)
x.size.append(7)
print(Label.size)
