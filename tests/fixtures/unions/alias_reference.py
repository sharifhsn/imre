from alias_layout import Part, Token


def count(value: Part) -> int:
    return value.number


print(count(Token("alpha")))
