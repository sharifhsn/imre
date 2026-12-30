class Builder:
    count: int
    code: int
    label: str

    def __init__(source, count: int):
        source.count = count
        source.code, source.label = source.dispatch()

    def dispatch(source) -> tuple[int, str]:
        return source.row(source.count)

    def row(source, n: int) -> tuple[int, str]:
        return n, str(n)


try:
    state = Builder(4)
    print(state.code, state.label, state.count)
except (AttributeError, TypeError, ValueError, IndexError, NameError, AssertionError, RuntimeError) as exc:
    print(type(exc).__name__, str(exc))
