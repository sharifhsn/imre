"""Run installed Click's platform-independent argument expansion logic."""

import os
import sys

from click.utils import _expand_args


def exercise(case: str) -> None:
    os.environ["HOME"] = "tree///"
    os.environ["IMRE_EXPAND_DIR"] = "tree/sub"
    os.environ["IMRE_EXPAND_VAR"] = "$IMRE_EXPAND_DIR"
    if case == "expand-empty":
        print(_expand_args([]))
    elif case == "expand-literal":
        print(_expand_args(["", "-", "--flag", "tree/one.txt", "tree/missing"]))
    elif case == "expand-user":
        print(_expand_args(["~", "~/one.txt", "~/other.*", "~/*.txt", "~/.hidden*"]))
    elif case == "expand-vars":
        print(_expand_args(["$IMRE_EXPAND_DIR/*.txt", "${IMRE_EXPAND_DIR}/nested/*"]))
    elif case == "expand-preserve":
        print(
            _expand_args(["$IMRE_MISSING_85", "${IMRE_EXPAND_DIR", "$IMRE_EXPAND_VAR"])
        )
    elif case == "expand-recursive":
        print(_expand_args(["tree/**/*.txt", "tree/sub/**", "tree/**/two.txt"]))
    elif case == "expand-shallow":
        print(_expand_args(["tree/**/*.txt", "tree/**"], glob_recursive=False))
    elif case == "expand-disabled":
        print(
            _expand_args(
                ["~/*.txt", "$IMRE_EXPAND_DIR/*", "tree/*.txt"], user=False, env=False
            )
        )
    elif case == "expand-directory":
        print(_expand_args(["tree/*/", "tree/**/", "tree//sub//", "./tree/*/*.txt"]))
    elif case == "expand-class":
        print(_expand_args(["tree/[ot]*", "tree/?.py", "tree/[[]*", "tree/[bad"]))
    elif case == "expand-hidden":
        print(_expand_args(["tree/.h*", "tree/**/.hidden*", "tree/[.]hidden"]))
    elif case == "expand-links":
        print(_expand_args(["tree/broken", "tree/link/*.txt", "tree/l*/nested/*"]))
    elif case == "expand-many":
        print(
            _expand_args(
                ["tree/*/*.txt", "tree/not-*.txt", "tree/*.txt", "tree/*/*.txt"]
            )
        )
    else:
        raise RuntimeError("unknown expansion case")


exercise(sys.argv[1])
