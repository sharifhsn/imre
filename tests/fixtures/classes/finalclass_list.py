from typing import Final


class Label:
    size: Final = [1,2]


x = Label()
print(Label.size, x.size)
x.size.append(9)
print(Label.size)
