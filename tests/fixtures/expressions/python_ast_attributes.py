"""A position name can be a regular field or a location attribute."""

import ast


def lines(node: ast.AST, name: str) -> None:
    print(node.__class__.__name__, hasattr(node, name))
    try:
        print(node.lineno)
    except AttributeError:
        print("no direct line")
    try:
        print(repr(getattr(node, name)))
    except AttributeError:
        print("no reflected line")


def describe(node: ast.AST) -> None:
    print(node._fields, node._attributes, node.__match_args__)
    for key in ("_fields", "_attributes", "__match_args__"):
        print(hasattr(node, key), repr(getattr(node, key)))
    for key in ("lineno", "col_offset", "end_lineno", "end_col_offset"):
        if hasattr(node, key):
            print(key, repr(getattr(node, key)))


def run() -> None:
    module = ast.parse("π = 1\n# type: ignore[test]\n", type_comments=True)
    lines(module, "lineno")
    lines(module.body[0], "lineno")
    lines(module.type_ignores[0], "lineno")
    print(module.type_ignores[0].lineno)
    describe(module)
    describe(module.body[0])
    describe(module.type_ignores[0])


run()
