def run(args: dict[str, list[int]]) -> int:
    def read(**options: list[int]) -> int:
        options["k"].append(6)
        return len(options["k"])

    return read(**args) + len(args["k"])


print(run({"k": [5]}))
