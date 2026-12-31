from typing import overload


def build(text: str, suffix: str) -> str:
    prompt = text
    prompt += suffix
    return prompt


@overload
def prompt(value: int) -> str: ...


@overload
def prompt(value: str) -> str: ...


def prompt(value: int | str) -> str:
    return str(value)


print(build("option", "?"))
print(prompt("call"))
