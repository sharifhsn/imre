from typing import Final


class Label:
    size: Final = 'λ'


x = Label()
print(Label.size, x.size)
