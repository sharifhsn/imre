PRIMES: frozenset[int] = frozenset({2, 3, 5, 7})
EMPTY: frozenset[int] = frozenset()
PAIRS: frozenset[tuple[int, str]] = frozenset({(1, "a"), (2, "b")})


def show(values: frozenset[int]) -> str:
    return ",".join([str(value) for value in sorted(values)])


def build(limit: int) -> frozenset[int]:
    return frozenset(value * value for value in range(limit))


def from_list(values: list[int]) -> frozenset[int]:
    return frozenset(values)


def odd_squares(limit: int) -> frozenset[int]:
    return frozenset({value * value for value in range(limit) if value % 2 == 1})


def doubled(values: list[int]) -> frozenset[int]:
    return frozenset([value * 2 for value in values])


def from_set(values: set[int]) -> frozenset[int]:
    frozen = frozenset(values)
    values.add(99)
    return frozen


def kind(value: frozenset[int] | None) -> str:
    if value is None:
        return "none"
    return "frozenset" if isinstance(value, frozenset) else "other"


print(len(PRIMES), 3 in PRIMES, 4 in PRIMES, len(EMPTY), 1 in EMPTY)
print(show(PRIMES), show(build(5)), show(from_list([4, 4, 1])))
print(show(odd_squares(6)), show(doubled([3, 1, 3])), show(frozenset((9, 8, 9))))
source = {1, 2}
copy = from_set(source)
print(show(copy), sorted(source), len(copy))
evens = frozenset((2, 4, 6))
print(show(PRIMES | evens), show(PRIMES & evens), show(PRIMES - evens))
print(show(PRIMES.union(evens)), show(evens.copy()))
print(PRIMES == frozenset([7, 5, 3, 2]), PRIMES == evens, PRIMES != evens)
print(hash(PRIMES) == hash(frozenset([7, 5, 3, 2, 2])), hash(PRIMES) == hash(evens))
print(hash(frozenset({1, 2, 3})), hash(EMPTY), hash(frozenset({b"a", b"bc"})) == hash(frozenset([b"bc", b"a"])))
print((2, "b") in PAIRS, (2, "a") in PAIRS, len(PAIRS))
total = 0
for prime in PRIMES:
    total += prime
print(total, bool(PRIMES), bool(EMPTY), kind(PRIMES), kind(None))

# A frozenset is a dictionary key and a set member by its members.
names: dict[frozenset[int], str] = {frozenset({1, 2}): "low", frozenset({8, 9}): "high"}
print(names[frozenset({2, 1})], frozenset({9, 8}) in names, frozenset({1}) in names)
names[frozenset([2, 1])] = "replaced"
print(len(names), names[frozenset({1, 2})])
groups: set[frozenset[int]] = {frozenset({1}), frozenset({1}), frozenset({2, 3})}
print(len(groups), frozenset({3, 2}) in groups, frozenset({3}) in groups)
words: set[frozenset[str]] = {frozenset(["a", "b"]), frozenset(["b", "a"]), frozenset(["c"])}
print(len(words), frozenset(["b", "a"]) in words)
letters = frozenset(["a", "b"]) | frozenset(["c"])
print(sorted(letters), sorted(letters & frozenset(["a", "z"])), sorted(letters - frozenset(["a"])))
print(letters == frozenset(["c", "b", "a"]), len(letters))
nested: frozenset[frozenset[int]] = frozenset({frozenset({1, 2}), frozenset({2, 1}), frozenset({3})})
print(len(nested), frozenset({1, 2}) in nested, frozenset({4}) in nested)
