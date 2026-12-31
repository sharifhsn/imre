def fail(data: list[int]) -> None:
    assert False, data


def run() -> None:
    data = [1, 2]
    try:
        fail(data)
    except AssertionError as error:
        saved = error
    else:
        raise ValueError("missing")
    data.append(5)
    print(saved.args, str(saved))


run()
