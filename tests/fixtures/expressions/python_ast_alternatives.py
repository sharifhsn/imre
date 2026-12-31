"""Closed alternatives share a syntax handle and keep their concrete identity."""
import ast


class Calls(ast.NodeVisitor):
    def __init__(self) -> None:
        self.count = 0

    def visit_Assign(self, node: ast.Assign | ast.AnnAssign) -> None:
        print(node.__class__.__name__, node.lineno)
        if isinstance(node.value, ast.Call) and isinstance(node.value.func, ast.Name):
            print(node.value.func.id, len(node.value.args))
            self.count += 1
        self.generic_visit(node)

    def visit_AnnAssign(self, node: ast.AnnAssign) -> None:
        self.visit_Assign(node)


def read(node: ast.Name | ast.Call | ast.Constant) -> None:
    if isinstance(node, ast.Name):
        print(node.id)
    if isinstance(node, ast.Call):
        print(len(node.args))
    if isinstance(node, ast.Constant):
        print(repr(node.value))


def run(text: str) -> None:
    module = ast.parse(text)
    reader = Calls()
    reader.visit(module)
    print(reader.count)
    for node in ast.walk(module):
        if isinstance(node, ast.Call):
            read(node)
        if isinstance(node, ast.Constant):
            read(node)
        if isinstance(node, ast.Name):
            read(node)


run("x = f(1)\ny: int = g(2, 3)\nz: str\nw = 3\nu = obj.m(4)\n")
