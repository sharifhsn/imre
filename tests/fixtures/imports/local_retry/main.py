"""A module whose initializer raised is not started: the next import runs it again."""


def load() -> int:
    from flaky import VALUE

    return VALUE


for attempt in range(3):
    try:
        print("loaded", load())
    except RuntimeError as error:
        print("failed:", error)
