def run(reverse: bool) -> None:
    def key(n: int) -> tuple[bool, float]:
        priority: float = n
        if n == -1:
            priority = 9007199254740992.0
        elif n == -2:
            priority = float("inf")
        elif n == -3:
            priority = float("-inf")
        elif n == -4:
            priority = -0.25
        elif n == -5:
            priority = -0.0
        elif n == -6:
            priority = 9007199254740994.0
        return False, priority

    items = [2**53 + 1, -1, 2**53, -2, 10**350, -3, -10**350, -4, -5, 0, -6, 2**53 + 2]
    print(sorted(items, key=key, reverse=reverse))
    items.sort(key=key, reverse=reverse)
    print(items)


run(False)
run(True)
