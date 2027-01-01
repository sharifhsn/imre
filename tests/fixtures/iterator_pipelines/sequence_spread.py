from collections.abc import Sequence


def consume(dest: list[str], *words: str) -> None:
    dest[0] = "changed"
    print(len(words), words[0], words[-1])


def forward(dest: list[str], seq: Sequence[str]) -> None:
    consume(dest, *seq)


def run() -> None:
    words = ["old", "tail"]
    forward(words, words)
    print(words[0])
    forward(words, ("tuple", "end"))


run()
