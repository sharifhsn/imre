"""Native Python AST ownership, source positions, annotations and field reads."""

import ast


def describe(node: ast.AST) -> None:
    print(node.__class__.__name__, isinstance(node, ast.AST))
    for name in node._fields:
        value = getattr(node, name)
        print(name, value.__class__.__name__, isinstance(value, list))


def first(src: str) -> ast.AST:
    tree = ast.parse(src, "<example>", feature_version=(3, 14), type_comments=True)
    return tree.body[0]


def inspect_constant(node: ast.Constant) -> None:
    print(node.kind == "u", isinstance(node.value, str))
    saved = getattr(node, "kind")
    node.kind = None
    print(node.kind is None, repr(saved))


def check() -> None:
    statement = first("π = 'é'  # type: str\n")
    describe(statement)
    print(statement.lineno, statement.col_offset, statement.end_lineno, statement.end_col_offset)
    print(isinstance(statement, ast.Assign), isinstance(statement, ast.FunctionDef))
    tree = ast.parse("del a, (b, c)\n# type: ignore[attr-defined]\n", type_comments=True)
    describe(tree)
    print(len(tree.body), len(tree.type_ignores))
    for item in ast.walk(tree):
        print(item.__class__.__name__)
    for item in ast.iter_child_nodes(statement):
        print(item.__class__.__name__)
    try:
        ast.parse("def missing(:", "test.py")
    except SyntaxError:
        print("syntax")


check()
