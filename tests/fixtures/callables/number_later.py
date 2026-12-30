def run() -> None:
    def score(n: int) -> tuple[float, int]:
        if n == 0:
            return n, 3
        if n == 1:
            return 0.0, 2
        if n == 2:
            return -0.0, 2
        if n == 3:
            return -1.5, 4
        return n, 1

    for reverse in [False, True]:
        print(sorted([4, 2, 1, 3, 0, 5, 1], key=score, reverse=reverse))


run()
