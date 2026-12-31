def scan(flag: bool, data: list[int]) -> None:
    if flag:
        values = (k * 3 for k in data if k > 1)
        for n in values:
            print(n)
    else:
        alt = (k * 5 for k in data if k > 1)
        for n in alt:
            print(n)


scan(True, [4, 2, 0, 9])
scan(False, [3, 1])
scan(True, [])
