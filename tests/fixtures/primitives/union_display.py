import os
from pathlib import Path


def render(value: int | str | bytes | Path | None) -> str:
    return f"<{value}>"


print(render("a b"), render(Path("not/quöted")), render(None))
print(render(b"\xff.py"), render(42))
try:
    os.stat("")
except OSError as error:
    print(f"{error.filename} is missing")
