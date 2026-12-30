def run(values: list[str]) -> None:
    def key(word: str) -> tuple[bool, float]:
        try:
            rank: float = values.index(word)
        except ValueError:
            rank = float("inf")
        return word != "eager", rank

    print(sorted(["a", "tail", "eager", "b", "absent", "a"], key=key))


run(["b", "a", "b"])
run([])
