"""Nested loops with writes before overflow, large values and indexing failures."""


def scatter(out: list[int], offsets: list[int], width: int, bias: int) -> int:
    row = 0
    checksum = 0
    while row < width:
        col = 0
        while col < width:
            col += 1
            if row == col:
                continue
            i = offsets[col - 1]
            old = out[i]
            value = (old + bias) ^ row
            out[i] = value
            checksum += value
            if old == 17:
                break
        else:
            checksum -= row
        row += 1
    return checksum


def update(data: list[int], limit: int, value: int) -> int:
    count = 0
    while count < limit:
        count += 1
        i = 0
        while i < count:
            data[i] = value
            i += 1
            value = (value | i) - count
            if value == 19:
                return count
    return value


def finish(data: list[int], width: int) -> int:
    i = 0
    total = 0
    while i < width:
        j = 0
        while j <= i:
            data[j] = data[j] + 1
            total += data[j]
            j += 1
        i += 1
    data.append(total)
    return data[-1]


def exercise() -> None:
    large = 1 << 87
    for value in [0, (1 << 62) - 1, large, -large]:
        for size in [0, 1, 4, 8, 12]:
            row = [value] * size
            print(finish(row, size), row)
    for bias in [0, 3, -5, 1 << 61, -(1 << 62), large, -large]:
        for last in [0, -1, -4, -5, 4, 5, large, -large]:
            for old in [1, 17, (1 << 62) - 1, -(1 << 62), large, -large]:
                data = [2, old, 10, 4]
                try:
                    print(scatter(data, [2, 1, last], 3, bias))
                except IndexError as error:
                    print(str(error))
                print(data)
                data = [3, old, 2, 1]
                try:
                    print(update(data, 4, bias))
                except IndexError as error:
                    print(str(error))
                print(data)
    for n in range(7):
        shared = [0, 1, 2, 3, 4, 5]
        try:
            print(scatter(shared, shared, n, 1))
        except IndexError as error:
            print(str(error))
        print(shared)
    data = [11, 13, 15]
    print(update(data, 2, 21))
    print(data)
    try:
        print(update(data, 4, 9))
    except IndexError as error:
        print(str(error))
    print(data)


exercise()


def finish_updates(xs: list[int], rows: int, end: int) -> int:
    i = 0
    while i < rows:
        j = 0
        while j < rows:
            xs[j] = xs[j] + i
            j += 1
        i += 1
    xs[0] = xs[0] + 1
    if end == rows or (xs[end] > 0 and xs[end] != xs[0]):
        return xs[0]
    return xs[0] - 2


def check_final_stores() -> None:
    for end in [2, 1, -1, 20, 1 << 100]:
        data = [7, 5]
        try:
            print(finish_updates(data, 2, end))
        except IndexError:
            print("invalid index")
        print(data)
    data = [(1 << 62) - 2, 5]
    print(finish_updates(data, 2, 2), data)


check_final_stores()
