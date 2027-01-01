items = [1]


def take(value: list[int] = items) -> None:
    value.append(len(value) + 1)
    print(value)


take()
take()
print(items)
take([7])
take()
