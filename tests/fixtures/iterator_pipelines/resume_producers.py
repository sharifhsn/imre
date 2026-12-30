from collections.abc import Iterator


def walk(depth: int, log: list[int]) -> Iterator[int]:
    log.append(10 + depth)
    if depth == 0:
        yield -3
        log.append(100)
        return
    yield depth
    for item in walk(depth - 1, log):
        yield item
        if item == 1:
            yield 9
    log.append(100 + depth)
    yield -depth


def fail(log: list[int]) -> Iterator[int]:
    yield 77
    log.append(88)
    yield 99
    raise ValueError("after yield")


def consume(stop: int) -> None:
    log: list[int] = []
    for n in walk(3, log):
        print(n, len(log))
        if n == stop:
            break
    print(log)


def errors() -> None:
    log: list[int] = []
    try:
        for i in fail(log):
            print(i)
    except ValueError as exc:
        print(str(exc))
    print(log)
    try:
        for i in walk(4, log):
            if i == 2:
                raise ValueError("consumer")
    except ValueError as exc:
        print(str(exc))
    print(log)


def span(n: int, events: list[int]) -> Iterator[int]:
    events.append(0)
    yield 3
    events.append(1)
    if n < 2:
        yield 5
    else:
        yield 7
    events.append(2)
    for i in range(n):
        if i == 2:
            continue
        if i == 4:
            break
        yield i
    else:
        yield -1
    events.append(3)


def use(n: int) -> None:
    events: list[int] = []
    saved = span(n, events)
    n = 0
    count = 0
    for item in saved:
        count += item
        print(count, n)
    print(events)
    events.clear()
    print(any(span(n, events)))
    print(events)
    events.clear()
    print(all(span(n, events)))
    print(events)
    events.clear()
    print(list(span(n, events)))
    print(events)


def recursive(n, log):
    log.append(n)
    if n == 0:
        yield 0
        return
    yield n
    for item in recursive(n - 1, log):
        yield item
        yield -item
    log.append(-n)


def visit(n: int) -> None:
    visits: list[int] = []
    it = recursive(n, visits)
    x = 0
    for item in it:
        x += item
        print(x, item)
    print(visits)


consume(-3)
consume(9)
consume(55)
errors()
for depth in [0, 2, 4, 6]:
    use(depth)
visit(4)
log: list[int] = []
items = recursive(3, log)
counter = 0
for item in items:
    counter += item
    print(counter, item)
print(log)
