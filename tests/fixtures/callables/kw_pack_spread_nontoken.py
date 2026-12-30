def run(args: dict[str, int]) -> int:
    def read(**options: int) -> int:
        return options["x-y"]

    return read(**args)


print(run({"x-y": 21}))
