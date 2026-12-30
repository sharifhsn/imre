def run(args: dict[str, int]) -> int:
    def read(limit: int, /, **options: int) -> int:
        return limit + options["limit"]

    return read(3, **args)


print(run({"limit": 9}))
