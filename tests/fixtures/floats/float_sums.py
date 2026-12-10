"""sum() of stored floats with CPython's compensated summation."""


def mean(values: list[float]) -> float:
    return sum(values) / len(values)


def totals() -> None:
    cancel = [1e100, 1.0, -1e100]
    tenths = [0.1, 0.1, 0.1, 0.1, 0.1, 0.1, 0.1, 0.1, 0.1, 0.1]
    wide = [1.0, 1e100, 1.0, -1e100]
    print(sum(cancel, 0.0), sum(tenths, 0.0), sum(tenths, 0.0) == 1.0)
    print(sum(cancel) / 1, sum(tenths) / 2, mean(tenths), mean(wide))
    print(float(sum(cancel)), float(sum(tenths)))
    print(sum(tenths) + 0.5, 0.5 + sum(tenths), sum(tenths) - 0.25, sum(tenths) * 2.0, 2.0 * sum(cancel))
    print(sum(tenths) < 1.5, sum(tenths) == 1.0, 0.9999 < sum(tenths), sum(cancel) >= 1.0)
    print(sum(tenths, start=0.25), sum(cancel, -1.0))
    large = [1e308, 1e308]
    back = [1e308, 1e308, -1e308]
    print(sum(large, 0.0), sum(back, 0.0))
    empty: list[float] = []
    print(sum(empty, 0.0), sum(empty, -0.0), sum(empty) / 1, float(sum(empty)), sum(empty) + 1.5, sum(empty) == 0.0)
    inf = float("inf")
    nan = float("nan")
    first = [inf, 1.0]
    both = [inf, -inf]
    unknown = [nan, 1.0]
    middle = [1.0, inf, 1.0, 2.0]
    print(sum(first, 0.0), sum(both, 0.0), sum(unknown, 0.0), sum(middle, 0.0))
    zeros = [-0.0, -0.0]
    print(sum(zeros, 0.0), sum(zeros, -0.0), sum(zeros) / 1)
    ratios: dict[str, list[float]] = {"en": [0.25, 0.5, 0.75], "fr": [0.1, 0.2], "de": [1e16, 1.0, -1e16]}
    for language in ["en", "fr", "de"]:
        print(language, round(sum(ratios[language]) / len(ratios[language]), 4), sum(ratios[language], 0.0))
    small = [3.0, 1e-16, 1e-16, 1e-16, 1e-16]
    print(sum(small, 0.0), sum(small) / 1.0, sum(small) * 1.0 == 3.0000000000000004)


totals()
