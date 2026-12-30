"""Check both tables built by the installed blib2to3 package."""

import sys

from blib2to3.pgen2.grammar import opmap
from blib2to3.pgen2.token import NT_OFFSET, tok_name


def show(case: str) -> None:
    if case == "operators":
        print(len(opmap))
        for operator, code in opmap.items():
            print(operator, code, tok_name[code])
    elif case == "tokens":
        print(len(tok_name), NT_OFFSET)
        for code, name in tok_name.items():
            print(code, name)
    elif case == "aliases":
        left = opmap["!="]
        right = opmap["<>"]
        print(left == right, left, right, tok_name[left])
    elif case == "mutate":
        original = opmap["+"]
        opmap["+"] = NT_OFFSET
        print(opmap["+"], tok_name[opmap["+"]], tok_name[original])
    else:
        found = opmap.get(case)
        if found is None:
            print("unknown", case)
        else:
            print(case, found, tok_name[found])


show(sys.argv[1])
