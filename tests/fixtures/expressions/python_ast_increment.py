"""Move a parsed tree using the public line-number helper."""

import ast
from ast import increment_lineno


def fallback() -> int:
    print("default")
    return 90


def run() -> None:
    source = "π=2\n# type: ignore[a]\nreturn_value = π + 1\n"
    tree = ast.parse(source, type_comments=True)
    first = tree.body[0]
    note = tree.type_ignores[0]
    print(getattr(first, "lineno", fallback()) + 1)
    print(getattr(tree, "lineno", fallback()) + 2)
    first.end_lineno = None
    del note.lineno
    print(increment_lineno(tree) is tree)
    print(first.lineno, first.end_lineno, note.lineno)
    ast.increment_lineno(tree, 11)
    print(first.col_offset, first.end_col_offset)
    for node in ast.walk(tree):
        print(node.__class__.__name__, getattr(node, "lineno", 0), getattr(node, "end_lineno", 0))
    print(ast.increment_lineno(first, -3) is first)
    print(first.lineno, first.end_lineno, note.lineno)


run()
