"""The standard visitor selects a method by concrete class name."""

import ast
from ast import NodeVisitor as Visitor


class Count:
    def __init__(self, value: int) -> None:
        print("node", value)
        self.value = value


class Other:
    def __init__(self, label: str) -> None:
        self.label = label


class Reader(Visitor):
    def __init__(self, bias: int) -> None:
        print("reader", bias)
        self.bias = bias

    def visit_Count(self, node: Count) -> int:
        self.bias += 1
        return self.bias + node.value

    def generic_visit(self, node: Other) -> int:
        print(node.label)
        return self.bias


class Offset(Reader):
    def visit_Count(self, node: Count) -> int:
        return self.bias - node.value


class Explicit(ast.NodeVisitor):
    def __init__(self, bias: int) -> None:
        self.bias = bias

    def visit(self, node: Count) -> int:
        return self.bias * node.value


def read(reader: Reader, node: Count) -> int:
    return reader.visit(node)


def run() -> None:
    a = Reader(8)
    message = Other("fallback")
    print(a.visit(Count(4)))
    value = Count(10)
    print(read(a, value))
    print(a.visit(message))
    print(read(Offset(41), value))
    print(Explicit(3).visit(value))
    print(Reader(7).visit(Count(9)))


run()
