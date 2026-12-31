def run(args: dict[str, int]) -> int:
    def read(**options: int) -> int:
        options["limit"] = 1
        return options["limit"]

    return read(**args) + args["limit"]


print(run({"limit": 9}))
