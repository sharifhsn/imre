"""The standard visitor selects a method by concrete class name."""

import ast
from ast import NodeVisitor as Visitor


def traced(label: str, value: int) -> int:
    print(label, value)
    return value


class Count:
    def __init__(self, value: int) -> None:
        self.value = value


class Other:
    def __init__(self, label: str) -> None:
        self.label = label


class Reader(Visitor):
    def __init__(self, bias: int) -> None:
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
    a = Reader(traced("reader", 8))
    message = Other("fallback")
    print(a.visit(Count(traced("node", 4))))
    value = Count(traced("node", 10))
    print(read(a, value))
    print(a.visit(message))
    print(read(Offset(traced("reader", 41)), value))
    print(Explicit(3).visit(value))
    print(Reader(traced("reader", 7)).visit(Count(traced("node", 9))))


run()
