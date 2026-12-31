"""Direct reads through abstract and explicit syntax types share the same slots."""

import ast


def describe(node: ast.FunctionDef | ast.AsyncFunctionDef) -> None:
    print(node.name, len(node.body), repr(getattr(node, "name")))


def show() -> None:
    tree = ast.parse(
        "type Alias[T, *Ts, **P] = tuple[T]\n"
        "def read(): pass\n"
        "async def write(): pass\n"
        "try: pass\n"
        "except OSError as error: pass\n"
        "except: pass\n"
        "# type: ignore[misc]\n",
        type_comments=True,
    )
    for note in tree.type_ignores:
        print(note.lineno, note.tag)
    for node in tree.body:
        if isinstance(node, ast.TypeAlias):
            for param in node.type_params:
                print(param.name, repr(getattr(param, "name")))
        if isinstance(node, ast.FunctionDef):
            describe(node)
        if isinstance(node, ast.AsyncFunctionDef):
            describe(node)
        if isinstance(node, ast.Try):
            for handler in node.handlers:
                print(handler.name, len(handler.body))


show()
