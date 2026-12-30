from typing import Final


class Label:
    size: Final = ('x',5)


x = Label()
print(Label.size, x.size)
