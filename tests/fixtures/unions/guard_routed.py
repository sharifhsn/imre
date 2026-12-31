class Queue:
    count: int

    def __init__(owner, n: int):
        owner.count = n

    def take(owner) -> None:
        owner.count -= 1


def update(x: object | None) -> bool:
    if not isinstance(x, Queue):
        return False
    x.take()
    return True


def check() -> None:
    q = Queue(15)
    print(update(None), update(q), update(4), q.count)
    print(update(q), q.count)
    item: object = q
    print(q is item, item is q, update(item), q.count)


check()
