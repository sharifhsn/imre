def display(n: int = 11) -> str:
    return str(n)


def change(flag: bool, **opts: int) -> str:
    if flag:
        opts = {"n": i for i in range(3)}
    return str(opts["n"])


print(change(False, n=2), change(True, n=2))
