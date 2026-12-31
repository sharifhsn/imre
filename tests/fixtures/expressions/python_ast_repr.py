"""Python 3.14 syntax display and suspended traversal cleanup."""

import ast


def render(text: str) -> None:
    parsed = ast.parse(text)
    print(repr(parsed))
    print(f"{parsed!r}")
    print(repr(getattr(parsed, "body")))
    for value in ast.walk(parsed):
        print(repr(value))
        if isinstance(value, ast.Constant):
            print(repr(value.value), f"{value.value!r}")


def early_exit() -> None:
    for node in ast.walk(ast.parse("a = 1; b = 2")):
        if isinstance(node, ast.Name):
            break
    try:
        for item in ast.walk(ast.parse("x = 2; y = 3")):
            print(item.__class__.__name__)
            if isinstance(item, ast.Constant):
                raise ValueError("stop")
    except ValueError:
        print("stopped")


def check() -> None:
    render("x = 'one'; y = 'two'; z = 'three'")
    render("del a, (b, c)")
    render("f(u'λ', 2**5, value=b'x')")
    render("from mod import a, b, c, d")
    render("pass")
    early_exit()


check()
