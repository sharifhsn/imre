def compare(first: tuple[str, ...], second: tuple[str, ...]) -> None:
    print(first is second, id(first) == id(second), len(first), len(second))
    for name in second:
        print(name)


def observe(original: tuple[str, ...], *args: str) -> None:
    compare(original, args)
    compare(args, second=args)


def forward(*names: str) -> None:
    observe(names, *names)


forward("a", "b")
forward("alone")
forward()
