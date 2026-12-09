"""A module that compiles: nothing here is refused."""


def render(values: list[int]) -> str:
    return ", ".join([str(value) for value in values])
