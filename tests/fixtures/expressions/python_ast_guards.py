"""A sealed syntax path can be refined without caching the field value."""
import ast
from typing import TypeGuard


def named_method(value: ast.expr) -> TypeGuard[ast.Attribute]:
    return (
        isinstance(value, ast.Attribute)
        and isinstance(value.value, ast.Call)
        and isinstance(value.value.func, ast.Name)
        and value.value.func.id == "make"
    )


def check(node: ast.Expr) -> None:
    if (
        isinstance(node.value, ast.Call)
        and named_method(node.value.func)
        and node.value.func.attr == "load"
    ):
        print(node.value.func.attr, len(node.value.args))
    else:
        print("other")


def inspect(node: ast.Expr, replacement: ast.Expr) -> None:
    if isinstance(node.value, ast.Call):
        print("first", len(node.value.args))
        node = replacement
        if isinstance(node.value, ast.Name):
            print("new", node.value.id)


def run(src: str) -> None:
    first = ast.parse(src).body[0]
    final = ast.parse("later").body[0]
    if isinstance(first, ast.Expr) and isinstance(final, ast.Expr):
        check(first)
        inspect(first, final)


run("make().load(1)")
run("other().load(2)")
run("plain()")
run("x")
