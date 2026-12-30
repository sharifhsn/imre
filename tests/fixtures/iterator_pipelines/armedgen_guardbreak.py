def scan(flag: bool, data: list[int]) -> None:
    if flag:
        values = (k * 3 for k in data if k > 1)
        for n in values:
            print(n)
            if n > 8:
                break
        else:
            print(42)
    print("end")


scan(True, [4, 2, 0, 9])
scan(False, [3, 1])
scan(True, [])
