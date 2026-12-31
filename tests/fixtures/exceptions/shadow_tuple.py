class Tagged(Exception):
    pass


class ValueError(Tagged):
    pass


class Detail(ValueError):
    pass


try:
    raise Detail("chosen")
except (TypeError, ValueError) as exc:
    print(str(exc))
