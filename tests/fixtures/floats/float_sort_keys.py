"""sorted() and list.sort() by float keys: `<` only, stable, also with reverse=True."""


def second(pair: tuple[str, float]) -> float:
    return pair[1]


def main() -> None:
    languages = [("English", 0.5), ("French", 0.75), ("German", 0.5), ("Dutch", 0.25), ("Latin", 0.75), ("Greek", 0.5)]
    print(sorted(languages, key=lambda x: x[1]))
    print(sorted(languages, key=lambda x: x[1], reverse=True))
    print(sorted(languages, key=second, reverse=True)[:3])
    languages.sort(key=lambda x: x[1])
    print(languages)
    languages.sort(key=lambda x: -x[1])
    print(languages)
    ratios = [0.5, -1.5, 0.0, -0.0, 2.5, 1e308, -1e308, 5e-324, 0.5, float("inf"), float("-inf")]
    print(sorted(ratios))
    print(sorted(ratios, reverse=True))
    ratios.sort()
    print(ratios[0], ratios[-1], len(ratios))
    words = ["pear", "fig", "banana", "kiwi", "apple"]
    print(sorted(words, key=lambda word: len(word) / 2))
    print(sorted(words, key=lambda word: len(word) / 2, reverse=True))
    zeros = [(1, 0.0), (2, -0.0), (3, 0.0), (4, -0.0)]
    print(sorted(zeros, key=lambda pair: pair[1]))
    print(sorted(zeros, key=lambda pair: pair[1], reverse=True))
    empty: list[tuple[str, float]] = []
    print(sorted(empty, key=lambda x: x[1], reverse=True))


main()
