value: list[int] = [17]


def replace(use_default: bool) -> None:
    global value
    if use_default:
        value = [51]
    else:
        value = []
        value.append(42)
    value.append(87)
