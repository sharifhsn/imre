def pick(k: int) -> int:
    print("pull", k)
    return k + 3


def scan(flag: bool, data: list[int]) -> None:
    if flag:
        values = (pick(k) > 6 for k in data)
        print(any(values))
    print("end")


scan(True, [4, 2, 0, 9])
scan(False, [3, 1])
scan(True, [])
