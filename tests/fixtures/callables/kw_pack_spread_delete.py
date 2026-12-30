def run(args: dict[str, int]) -> int:
    def read(**options: int) -> int:
        del options["limit"]
        return len(options)

    return read(**args) + len(args)


print(run({"limit": 9}))
