from statistics import StatisticsError, fmean, mean, pstdev, pvariance, stdev, variance


def append_value(values: list[float], value: float) -> int:
    values.append(value)
    return len(values)


def inspect(values: list[float], start: int, stop: int) -> None:
    try:
        print(mean(values[start:stop]), fmean(values[start:stop]))
        print(pstdev(values[start:stop]), pvariance(values[start:stop]))
        print(stdev(values[start:stop]), variance(values[start:stop]))
    except StatisticsError as error:
        print(error)


items = [3.5, 8.25, 5.0, -0.5, 0.0]
inspect(items, -3, 50)
inspect(items, -(1 << 83), 1 << 112)
inspect(items, 5, 1)
inspect(items, -2, -1)
print(mean(items[:append_value(items, -0.5)]), items)
print(stdev(items[::-1]), stdev(items[::2]))
try:
    print(mean(items[::0]))
except ValueError as error:
    print(error)
inspect([0.1, 0.2, 0.3, 10.3], 0, 3)
