class Tagged(Exception):
    pass


class ValueError(Tagged):
    pass


class Detail(ValueError):
    pass


try:
    raise Detail("custom")
except Tagged as exc:
    print(type(exc).__name__, isinstance(exc, ValueError), str(exc))
