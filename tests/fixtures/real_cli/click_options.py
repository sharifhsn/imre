"""Use the wheel's real option parser and retain the original parameters."""

import sys
from click import Command, Context, Option, UsageError
from click._utils import FLAG_NEEDS_VALUE, UNSET
from click.parser import _OptionParser


def normalize(word: str) -> str:
    return word.casefold()


def exercise(args: list[str]) -> None:
    ctx = Context(Command("collect"), token_normalize_func=normalize)
    parser = _OptionParser(ctx)
    name = Option(("--Name", "-N"))
    pair = Option(("--pair",), nargs=2)
    optional = Option(("--optional",), prompt=True, prompt_required=False)
    parser.add_option(name, ("--Name", "-N"), "name")
    parser.add_option(pair, ["--pair"], "pair", nargs=2)
    parser.add_option(optional, ["--optional"], "optional")
    try:
        values, rest, order = parser.parse_args(args)
    except UsageError as error:
        print(str(error))
        return
    for key in ("name", "pair", "optional"):
        value = values.get(key, UNSET)
        if value is UNSET:
            print(key, "missing")
        elif value is FLAG_NEEDS_VALUE:
            print(key, "flag")
        else:
            print(key, value)
    print("rest", rest)
    for param in order:
        print(param is name, param is pair, param is optional)


exercise(sys.argv[1:])
