class Tagged(Exception):
    pass


class ValueError(Tagged):
    pass


class Detail(ValueError):
    pass


try:
    raise ValueError
except Tagged as exc:
    print(str(exc))
