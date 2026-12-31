from __future__ import annotations
from typing import Any

class Mode:
    def __init__(self, value: str):
        self.value = value

def classify(option: type[Any] | Mode | None) -> str:
    if option is None:
        return 'absent'
    if option is int:
        return 'integer'
    if isinstance(option, Mode):
        return option.value
    return 'other'

def forward(tag: Any | None = None) -> str:
    return classify(tag)

class Record:
    def __init__(self, option: Mode | Any | None = None):
        self.name = forward(option)

def create(kind: type[Record] | None=None) -> str:
    if kind is None:
        kind=Record
    return kind(int).name

def test() -> None:
    try:
        print(create(),create(Record))
    except Exception as err:
        print(str(err))
test()
