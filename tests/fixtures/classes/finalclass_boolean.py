from typing import Final


class Label:
    size: Final = False


x = Label()
print(Label.size, x.size)
