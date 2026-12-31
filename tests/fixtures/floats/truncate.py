def truncate(x: float) -> None:
    try:
        n = int(x)
        print(n, n + 1)
    except ValueError as error:
        print("value", error)
    except OverflowError as error:
        print("overflow", error)


for value in [
    -0.0,
    -1.9999,
    0.9999,
    4.75,
    -4611686018427388928.0,
    -4611686018427387904.0,
    -4611686018427387392.0,
    4611686018427387392.0,
    4611686018427387904.0,
    4611686018427388928.0,
    1.7976931348623157e308,
    float("nan"),
    float("inf"),
    float("-inf"),
]:
    truncate(value)
