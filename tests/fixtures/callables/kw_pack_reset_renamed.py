def output(value: int = 17) -> int:
    return value


def action(clear_flag: bool, **entries: int) -> int:
    if clear_flag:
        entries = {}
    return output(**entries)


print(action(False, value=9), action(True, value=9))
