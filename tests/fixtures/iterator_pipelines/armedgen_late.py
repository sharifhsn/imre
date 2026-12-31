def scan(flag: bool, data: list[int]) -> None:
    if flag:
        shift = 4
        options = (k + shift for k in data)
        for n in options:
            print(n)
            shift += 1
    print("end")


scan(True, [4, 2, 0, 9])
scan(False, [3, 1])
scan(True, [])
