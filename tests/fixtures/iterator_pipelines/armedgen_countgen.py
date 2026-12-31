from collections import Counter


def duplicates(names: list[str]) -> None:
    if __debug__:
        import warnings

        bins = Counter(n for n in names)
        duplicate = (key for key, count in bins.items() if count > 1)
        for item in duplicate:
            print(item)


duplicates(["é", "a", "b", "a", "é"])
duplicates([])
