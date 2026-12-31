"""Exact visit method lookup and CPython depth-first traversal."""

import ast


class Reader(ast.NodeVisitor):
    def __init__(self) -> None:
        self.total = 0

    def visit_Name(self, node: ast.Name) -> None:
        self.total += 1
        print(node.id, node.lineno)

    def visit_BinOp(self, node: ast.BinOp) -> None:
        print("sum")
        self.generic_visit(node)

    def visit_Constant(self, node: ast.Constant) -> None:
        print(repr(node.value))

    def visit_Expr(self, node: ast.Expr) -> None:
        print("skip")


def run(source: str) -> None:
    reader = Reader()
    reader.visit(ast.parse(source))
    print(reader.total)


run("a = x + 3\nignored()\nb = 4 + x + y")
run("def f(x):\n    return x\n")
