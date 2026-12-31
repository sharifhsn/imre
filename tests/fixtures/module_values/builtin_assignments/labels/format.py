def byte_count(text: str) -> int:
    input = text.encode()
    return len(input)


class Labels:
    def __init__(self, words):
        self.words = list(words)
