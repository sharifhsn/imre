def select(words: list[str]) -> None:
    tail: list[str] = []
    for index, word in enumerate(words):
        if index >= 2:
            tail.append(word)
    head: list[str] = []
    for j, value in enumerate(words):
        if 2 > j:
            head.append(value)
    all_words: list[str] = []
    for k, element in enumerate(words):
        if k > -1:
            all_words.append(element)
    empty: list[str] = []
    for z, token in enumerate(words):
        if z <= -1:
            empty.append(token)
    tail.append("!")
    head.append("?")
    if words:
        words[0] = "updated"
    print(head, tail, empty, all_words, words)


def observe(words: list[str]) -> None:
    word = "old"
    i = -1
    copied: list[str] = []
    for i, word in enumerate(words):
        if i >= 2:
            copied.append(word)
    print(i, word, copied)


def compare(text: str) -> None:
    observe(text.split())
    select(text.split())


for text in ["", "one", "one two", "a b c d", "α β γ δ ε"]:
    compare(text)
