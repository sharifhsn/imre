"""Exercise Click's program-name decisions with actual module handles."""

import sys

from click import utils
from click.utils import _detect_program_name


def exercise(case: str) -> None:
    if case == "implicit":
        print(_detect_program_name())
    elif case == "empty":
        print(_detect_program_name(""))
    elif case == "script":
        print(_detect_program_name("/opt/bin/tool"))
    elif case == "relative":
        print(_detect_program_name("./tools/東京.py"))
    elif case == "directory":
        print(repr(_detect_program_name("directory/")))
    elif case == "explicit":
        print(_detect_program_name("tool.exe", sys.modules["__main__"]))
    elif case == "module":
        print(_detect_program_name("/dir/sub.py", utils))
    elif case == "main":
        print(_detect_program_name("/dir/__main__.py", utils))
    elif case == "dot":
        print(_detect_program_name(".tool", utils))
    elif case == "suffix":
        print(_detect_program_name("one.two.py", _main=utils))
    else:
        raise RuntimeError("unknown program name case")


exercise(sys.argv[1])
