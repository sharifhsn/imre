class Context:
    queue: list[tuple[int, str]]
    code: int
    label: str

    def __init__(owner, data: list[tuple[int, str]]):
        owner.queue = data
        owner.select()

    def select(owner) -> None:
        pair = owner.queue.pop(0)
        while pair[0] == -1:
            pair = owner.queue.pop(0)
        owner.code, owner.label = pair


read = Context([(-1, "ignore"), (10, "alpha"), (11, "beta")])
print(read.code, read.label, len(read.queue))
