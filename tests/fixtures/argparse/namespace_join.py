"""An unannotated helper returns a subcommand namespace from differently narrowed
branches; the inferred result is the parent namespace, not a union of layouts."""

import argparse


def parse(words: list[str]):
    parser = argparse.ArgumentParser(prog="tool")
    parser.add_argument("--label", default="input")
    commands = parser.add_subparsers(dest="command", required=True)
    reader = commands.add_parser("read")
    reader.add_argument("--first", default="a.txt")
    writer = commands.add_parser("write")
    writer.add_argument("--text", default="hello")
    return parser.parse_args(words)


def checked(args: argparse.Namespace):
    # Returns the "read" layout here and the parent layout below.
    if args.command == "read":
        print("checked read", args.first)
        return args
    return args


def sibling(args: argparse.Namespace):
    # Returns the "read" layout and the "write" layout.
    match args.command:
        case "read":
            return args
        case "write":
            return args
    raise SystemExit(2)


def show(args: argparse.Namespace) -> None:
    print("label", args.label)
    if args.command == "read":
        print("first", args.first)
    elif args.command == "write":
        print("text", args.text)


def run(words: list[str]) -> None:
    args = checked(parse(words))
    show(args)
    if args.command == "write":
        print("narrowed", args.text)
    other = sibling(parse(words))
    print(other.label, other.command)
    show(other)
    if other.command == "read":
        print("narrowed", other.first)


run(["read", "--first", "b.txt"])
run(["--label", "L", "write", "--text", "hi"])
