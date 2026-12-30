"""Exercise Click's unmodified parameter hint and spelling diagnostics."""

import sys

from click.exceptions import _format_possibilities, _join_param_hints


def main(case: str) -> None:
    if case == "none":
        print(repr(_join_param_hints(None)))
    elif case == "str":
        print(repr(_join_param_hints("--name")))
    elif case == "empty-list":
        empty: list[str] = []
        print(repr(_join_param_hints(empty)))
    elif case == "tuple":
        names: tuple[str, ...] = ("-v", "--verbose", "δ")
        print(repr(_join_param_hints(names)))
    elif case == "quoted":
        print(repr(_join_param_hints(["--don't", "a\tb", "\n", "é"])))
    elif case == "one":
        print(_format_possibilities(["--name"]))
    elif case == "several":
        print(_format_possibilities(["--s", "-l", "--long", "--λ"]))
    elif case == "empty":
        choices: list[str] = []
        print(_format_possibilities(choices))


main(sys.argv[1])
