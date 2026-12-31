from collections.abc import Collection
from typing import Union


class Number:
    __slots__ = ("amount",)
    amount: int

    def __init__(self, amount: int):
        self.amount = amount


class Label:
    __slots__ = ("text",)
    text: str

    def __init__(self, text: str):
        self.text = text


Item = Union[Number, Label]


def weight(*, values: Collection[Item] = ()) -> int:
    result = 0
    for item in values:
        if isinstance(item, Number):
            result += item.amount
        else:
            result += len(item.text)
    return result


def forward(items: Collection[Item]) -> Collection[Item]:
    return items


data: list[Item] = [Number(5), Label("λx")]
view = forward(data)
print(weight(), weight(values=view))
data.append(Number(20))
print(weight(values=view))
