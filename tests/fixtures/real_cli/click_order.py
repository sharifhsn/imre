"""Check invocation order and stability using installed Click parameters."""

import sys
from click import Option, Parameter
from click.core import iter_params_for_processing


def exercise(case: str) -> None:
    first = Option(("--first",))
    eager = Option(("--version",), is_eager=True)
    tail = Option(("--tail",))
    help_option = Option(("--help",), is_eager=True)
    same_name = Option(("--first",))
    declared: list[Parameter] = [first, eager, tail, help_option, same_name]
    invoked: list[Parameter] = []
    if case == "empty":
        declared = []
    elif case == "repeat":
        invoked = [tail, first, tail, eager, first]
    elif case == "eager":
        invoked = [tail, help_option, eager]
    elif case == "reverse":
        invoked = [same_name, help_option, tail, eager, first]
    elif case == "external":
        invoked = [Option(("--unknown",)), same_name]
    elif case == "duplicate":
        declared = [tail, first, eager, tail, first]
        invoked = [first, tail]
    elif case != "absent":
        raise RuntimeError("unknown order case")
    ordered = iter_params_for_processing(invoked, declared)
    print(len(invoked), len(declared), len(ordered))
    for item in ordered:
        print(item is first, item is eager, item is tail, item is help_option, item is same_name)


exercise(sys.argv[1])
