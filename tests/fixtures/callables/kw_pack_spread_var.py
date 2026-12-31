def run(args: dict[str, int]) -> int:
    def read(*items: int, **options: int) -> int:
        return len(items) + options["limit"]

    return read(1, 2, 3, **args)


print(run({"limit": 9}))
