def scalar(x: int) -> None:
    def score(n: int) -> float:
        value: float = n
        if n < 0:
            value = 1.25
        return value

    result = score(x)
    print(isinstance(result, int), isinstance(result, float), result)


scalar(2**80 + 1)
scalar(-1)
