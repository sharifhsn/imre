from click.core import batch


def run() -> None:
    values = ["a", "b", "🌈", "d", "ending"]
    for n in [-1, 0, 1, 2, 3, 5, 9]:
        print(n, batch(values, n))
    print(batch([], 2))


run()
