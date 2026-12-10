from .compat import bytes, str
from .conn import BrokenPipeError, ConnectionError, connect
from .errors import HTTPError, ProtocolError, ReadTimeoutError, TimeoutError, lost
from .plain import builtin_reset, builtin_timeout, is_builtin_timeout


def act(step: int) -> None:
    if step < 4:
        connect(step)
    elif step == 4:
        raise ReadTimeoutError("read timeout")
    elif step == 5:
        builtin_timeout()
    elif step == 6:
        builtin_reset()
    elif step == 7:
        lost("lost")


def classify(step: int) -> str:
    try:
        act(step)
    except TimeoutError as error:
        return "module TimeoutError: " + repr(error)
    except BrokenPipeError as error:
        return "builtin BrokenPipeError: " + repr(error)
    except ConnectionError as error:
        return "builtin ConnectionError: " + repr(error)
    except ProtocolError as error:
        return "ProtocolError: " + repr(error)
    except OSError as error:
        return "OSError: " + repr(error)
    return "none"


def grouped(step: int) -> str:
    try:
        act(step)
    except (TimeoutError, ProtocolError) as error:
        return "http group: " + repr(error)
    except Exception as error:
        return "other: " + repr(error)
    return "none"


def kinds(step: int) -> list[bool]:
    try:
        act(step)
    except Exception as error:
        return [
            isinstance(error, TimeoutError),
            isinstance(error, HTTPError),
            isinstance(error, ConnectionError),
            isinstance(error, OSError),
            is_builtin_timeout(error),
        ]
    return []


def text() -> str:
    return str(12) + str(bytes(3))
