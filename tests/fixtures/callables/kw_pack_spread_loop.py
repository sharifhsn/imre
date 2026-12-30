def run(args: dict[str, int]) -> int:
    def read(**options: int) -> int:
        for key in options:
            print(key, options[key])
        return len(options)

    return read(**args)


print(run({"γ": 3, "x": 9, "λ": 1}))
