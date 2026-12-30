def source(d: dict[str, int]) -> dict[str, int]:
    print("evaluated")
    return d


def run(args: dict[str, int]) -> int:
    def read(**options: int) -> int:
        return options["limit"]

    return read(**source(args))


print(run({"limit": 9}))
