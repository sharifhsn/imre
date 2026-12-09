"""round() of ints, bools and floats; min() and max() of floats and of stored containers."""


def rounding() -> None:
    print(round(2.5), round(3.5), round(-2.5), round(-0.5), round(0.49999999999999994), round(7), round(True))
    print(round(2.675, 2), round(1.005, 2), round(0.125, 2), round(0.375, 2), round(-0.125, 2))
    print(round(1234.5678, -2), round(1250.0, -2), round(1350.0, -2), round(55.0, -1), round(45.0, -1))
    print(round(123.456, 0), round(-0.4, 0), round(0.5, 0), round(1.5, 0), round(2.5, 0))
    print(round(1e300, 5), round(1.5e-320, 320), round(123.456, 400), round(123.456, -400), round(-123.456, -400))
    print(round(1234567, -3), round(1500, -3), round(2500, -3), round(-1500, -3), round(-2500, -3), round(-1501, -3))
    print(round(15, -1), round(25, -1), round(5, -1), round(49, -2), round(50, -2), round(51, -2), round(7, 3), round(7, -20))
    print(round(10**30 + 5, -1), round(10**30 + 15, -1), round(True, -1), round(12, True))
    chaos = 0.123456789
    print(round(chaos * 100, ndigits=3), round(chaos, None), round(chaos * 100, 4))
    digits = 2
    for value in [0.0, -0.0, 1.0 / 3.0, 2.0 / 3.0, 1e16 + 1.0, 5e-324, 1.7976931348623157e308]:
        print(round(value, digits), round(value, -digits), round(value, 0))
    print(round(float("inf"), 2), round(float("nan"), 2), round(float("-inf"), -2))
    try:
        print(round(float("inf")))
    except OverflowError as error:
        print("OverflowError", error)
    try:
        print(round(float("nan")))
    except ValueError as error:
        print("ValueError", error)
    try:
        print(round(1.7976931348623157e308, -308))
    except OverflowError as error:
        print("OverflowError", error)


def extremes() -> None:
    usage = 0.25
    print(max(0.0, usage), min(0.0, usage), max(usage, 0.5, 0.75), min(1.5, usage, -2.0))
    print(max(0.0, -0.0), max(-0.0, 0.0), min(0.0, -0.0), min(-0.0, 0.0))
    nan = float("nan")
    print(max(nan, 1.0), max(1.0, nan), min(nan, 1.0), min(1.0, nan))
    ratios: dict[str, list[float]] = {"en": [0.5, 0.75, 0.25], "fr": [0.125], "de": [0.5, 0.5]}
    print([(language, max(values), min(values)) for language, values in ratios.items()])
    print(max(ratios["en"]), min(ratios["de"]))
    counts = [3, 1, 2]
    print(max(counts), min(counts), max([4, 9, 2]), min([4, 9, 2]))
    words = ["pear", "apple", "fig"]
    print(max(words), min(words))
    empty: list[float] = []
    try:
        print(max(empty))
    except ValueError as error:
        print("ValueError", error)
    try:
        print(min(empty))
    except ValueError as error:
        print("ValueError", error)
    print(round(max(ratios["en"]) * 100, 1), max(round(usage, 1), 0.1))


rounding()
extremes()
