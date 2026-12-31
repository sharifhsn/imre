"""Use the same environment and terminal for both reference processes."""

import os
import shutil


def width(limit: int) -> int:
    import shutil as tools

    return max(min(tools.get_terminal_size().columns, limit) - 2, 50)


def fallback() -> tuple[int, int]:
    print("fallback evaluated")
    return 31, 17


size = shutil.get_terminal_size()
print(size.columns, size.lines, size[0], size[1], len(size))
print(shutil.get_terminal_size(fallback=fallback()))
print(width(80))

os.environ["COLUMNS"] = "+1_29"
os.environ["LINES"] = "  ४२  "
print(shutil.get_terminal_size(), width(100))
os.environ["COLUMNS"] = "0"
print(shutil.get_terminal_size((65, -2)))
os.environ["LINES"] = "4__5"
print(shutil.get_terminal_size((111111111111111111111, -42)))
os.environ["COLUMNS"] = "123456789012345678901234567890"
os.environ["LINES"] = "-1"
print(shutil.get_terminal_size())
