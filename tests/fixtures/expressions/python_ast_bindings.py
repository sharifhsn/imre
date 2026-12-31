"""Native field selection and explicit heterogeneous bindings."""

import ast


def describe(source: str) -> None:
    for node in ast.walk(ast.parse(source)):
        for name in node._fields:
            value: object = getattr(node, name)
            cleaned: object
            if isinstance(value, str):
                cleaned = value.rstrip()
            else:
                cleaned = value
            print(name, f"{cleaned!r}", value.__class__.__name__)


def literal(source: str) -> object:
    expression = ast.parse(source, mode="eval")
    return getattr(expression.body, "value")


describe("x = ('tail  ', b'bytes', 1.25, None, 8, True, ..., 2j)")
describe("def f(x: int) -> str:\n    return 'λ'\n")
for src in ["7", "4611686018427387904", "1" * 65, "'π'", "b'xy'", "False", "0.5", "None"]:
    print(repr(literal(src)))
