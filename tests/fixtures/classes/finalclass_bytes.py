from typing import Final


class Label:
    size: Final = b'flag'


x = Label()
print(Label.size, x.size)
