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


def reflect(node: ast.AST) -> None:
    for name in node._fields:
        value: object = getattr(node, name)
        if isinstance(value, list):
            for item in value:
                if isinstance(item, ast.AST):
                    print(item.__class__.__name__)
        elif isinstance(value, ast.AST):
            print(value.__class__.__name__)
        elif isinstance(value, str):
            print(value.rstrip())
        else:
            print(f"{value!r}", value is None)


def visit(node: ast.AST) -> None:
    if isinstance(node, ast.Constant):
        alias = node
        inspect_constant(node)
        print(alias is node, alias.kind is None)
        reflect(node)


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
    reflect(statement)
    for name, field in ast.iter_fields(statement):
        print(name, field.__class__.__name__)
    for item in ast.walk(ast.parse("u'\u03bb'; None; 1024; 5.5; b'abc'; 1j; ...")):
        visit(item)
    for item in ast.iter_child_nodes(statement):
        print(item.__class__.__name__)
    try:
        ast.parse("def missing(:", "test.py")
    except SyntaxError:
        print("syntax")


check()
