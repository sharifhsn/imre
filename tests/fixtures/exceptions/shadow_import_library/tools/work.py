class Tagged(Exception):
    pass


class IndentationError(Tagged):
    pass


class Detail(IndentationError):
    pass


def launch() -> None:
    raise Detail("parse")
