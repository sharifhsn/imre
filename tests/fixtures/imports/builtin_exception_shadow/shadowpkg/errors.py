class HTTPError(Exception):
    pass


class ProtocolError(HTTPError):
    pass


# The module's ConnectionError is its own protocol error, not the builtin.
ConnectionError = ProtocolError


class TimeoutError(HTTPError):
    pass


class ReadTimeoutError(TimeoutError):
    pass


def lost(reason: str) -> None:
    raise ConnectionError(reason)
