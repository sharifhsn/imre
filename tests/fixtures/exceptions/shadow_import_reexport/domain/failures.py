class Tagged(Exception):
    pass


class ValueError(Tagged):
    pass


class Detail(ValueError):
    pass
