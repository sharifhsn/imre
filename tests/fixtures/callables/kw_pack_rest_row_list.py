def display(n: int = 11) -> str:
    return str(n)


def change(flag: bool, **opts: list[int]) -> str:
    if flag:
        opts["n"] = [4, 5]
    return str(opts["n"][0])


print(change(False, n=[2]), change(True, n=[2]))
