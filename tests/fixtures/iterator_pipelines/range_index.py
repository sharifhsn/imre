def check(start: int, stop: int, step: int) -> None:
    values = range(start, stop, step)
    for i in [0, 1, -1, -2, 10, -10, 2**99, -(2**100)]:
        try:
            print(values[i])
        except IndexError as e:
            print(e)


check(0, 12, 3)
check(12, -2, -4)
check(2, 2, 1)
check(0, 2**100, 1)
check(2**200, 0, -(2**100))
print(range(3)[True])


def probe() -> int:
    print("index")
    return -1


for step in [0, 1]:
    try:
        print(range(0, 8, step)[probe()])
    except ValueError as e:
        print(e)
