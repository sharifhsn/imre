"""AST instances share edits, preserve value snapshots and expose class defaults."""

import ast


def read(node: ast.AST, name: str) -> None:
    print(name, hasattr(node, name), repr(getattr(node, name, "not set")))


def remove_twice(node: ast.AST, name: str) -> None:
    delattr(node, name)
    read(node, name)
    try:
        delattr(node, name)
    except AttributeError as exc:
        print(str(exc))


def position(node: ast.AST, name: str, line: int) -> None:
    setattr(node, name, line)
    print(node.lineno, repr(getattr(node, name)))
    remove_twice(node, name)
    try:
        print(node.lineno)
    except AttributeError as exc:
        print(str(exc))
    node.lineno = 42
    read(node, name)


def value() -> str:
    print("evaluated default")
    return "empty"


def run() -> None:
    module = ast.parse("π = 7\n# type: ignore[a]\n", type_comments=True)
    note = module.type_ignores[0]
    other = module.type_ignores[0]
    print(note is other)
    note.tag = "before"
    old = getattr(note, "tag")
    setattr(other, "tag", "")
    print(repr(old), repr(note.tag), repr(getattr(note, "tag", value())))
    del note.tag
    read(other, "tag")
    try:
        print(other.tag)
    except AttributeError as exc:
        print(str(exc))
    try:
        print(repr(getattr(other, "tag")))
    except AttributeError as exc:
        print(str(exc))
    setattr(other, "tag", "restored")
    print(note.tag)
    position(note, "lineno", 1 << 88)
    print(other.lineno)
    statement = module.body[0]
    position(statement, "lineno", -1)
    remove_twice(statement, "end_lineno")
    print(statement.end_lineno)
    statement.end_lineno = 7
    print(statement.end_lineno)
    statement.end_lineno = None
    read(statement, "end_lineno")
    if isinstance(statement, ast.Assign):
        statement.type_comment = "str"
        read(statement, "type_comment")
        remove_twice(statement, "type_comment")
        print(statement.type_comment)
        statement.type_comment = None
        remove_twice(statement, "type_comment")
    print(repr(getattr(module, "lineno", None)))
    print(repr(getattr(module, "lineno", 1 << 80)))
    saved = getattr(module, "body")
    del module.body
    print(hasattr(module, "body"))
    print(repr(saved))
    print(note._fields)


run()
