import asyncio


async def leaf(name: str, i: int) -> int:
    print(name, "leaf", i)
    return i * (1 << 40)


async def worker(name: str, rounds: int) -> int:
    total = 0
    for i in range(rounds):
        total += await leaf(name, i)
    return total


async def main() -> None:
    async with asyncio.TaskGroup() as group:
        a = group.create_task(worker("a", 3))
        b = group.create_task(worker("b", 2))
    print("results", a.result(), b.result())
    print("direct", await worker("c", 2))


asyncio.run(main())
