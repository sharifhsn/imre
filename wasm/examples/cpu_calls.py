"""Single-threaded and call-heavy: recursion, list and dict work, strings."""


def fib(n: int) -> int:
    return n if n < 2 else fib(n - 1) + fib(n - 2)


def main() -> None:
    total = fib(32)
    counts: dict[str, int] = {}
    words: list[str] = []
    for i in range(200_000):
        word = "w" + str(i % 997)
        words.append(word)
        counts[word] = counts.get(word, 0) + 1
    words.sort()
    print(total, len(counts), words[0], words[-1], max(counts.values()))


main()
