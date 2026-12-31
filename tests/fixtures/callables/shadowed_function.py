def prompt(label: str) -> str:
    return label.upper()


def message(text: str, suffix: str, enabled: bool) -> str:
    prompt = text
    if enabled:
        prompt += suffix
    return f"ask: {prompt}"


def later(x: int) -> int:
    return 100 + x


class Item:
    def render(self, n: int) -> int:
        later: int = n
        later += 3
        return later


def alias(f: str) -> list[str]:
    prompt = [f]
    prompt.append(f + "!")
    return prompt


print(prompt("start"))
print(message("label", "?", False))
print(message("label", "?", True))
print(Item().render(7))
print(later(7))
print(alias("ℓ"))
print(prompt("after"))
