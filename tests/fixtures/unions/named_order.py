def make(n: int) -> int | tuple[int, int]:
    print("arg", n)
    if n < 0:
        return n
    return (n, n * 2)


def emit(pattern: str) -> None:
    try:
        print(pattern.format(b=make(3), a=make(-19), c=make(21)))
    except KeyError as e:
        print("missing", str(e))


emit("{a!r} {b} {a!s} {b!r}")
emit("{absent} {b} {a!s}")
emit("{{unused}}")


def single(pattern: str) -> str:
    return pattern.format(x=(11,))


print(single("{x!r} {x!s} {x}"))


def display(pattern: str, n: int) -> None:
    try:
        print(pattern.format(values=(n, 4)))
    except ValueError:
        print("digit limit")
    except KeyError as exc:
        print("missing", str(exc))


huge = 10 ** 4400
display("untouched", huge)
display("{missing} {values!r}", huge)
display("{values!r}", huge)
display("{values!s}", 2)
