from collections.abc import Iterator


def values() -> Iterator[int]:
    for i in range(2):
        if i:
            yield i
            yield i + 1


def countdown(n):
    yield n


print(sum(values()))
unused = values()
saved = values()
alias = saved
print(next(saved))
print(sum(alias))
print(sum(saved))
numbers = countdown(1)
print(sum(numbers))
print(sum(numbers))
