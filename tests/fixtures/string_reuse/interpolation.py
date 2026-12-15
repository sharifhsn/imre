def generate(n: int) -> str:
    text = "éa" * n
    if n > 0:
        print(len(text), text[n])
    return text


def borrowed(text: str) -> str:
    return text


def wrapped(n: int) -> None:
    left = "🦊[%s]\0" % generate(n)
    middle = f"🦊[{generate(n)}]\0"
    right = "🦊[" + generate(n) + "]\0"
    print(left == middle == right, len(left), left[n + 1])
    other = "prefix %s" % borrowed(left)
    print(len(left), len(other), left[0], other[7])


for n in [0, 6, 7, 8, 8192]:
    wrapped(n)
