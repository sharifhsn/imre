from .errors import ProtocolError, TimeoutError

# Not a no-op: importers can take the builtins from this module.
ConnectionError = ConnectionError
BrokenPipeError = BrokenPipeError


def connect(step: int) -> None:
    if step == 0:
        raise TimeoutError("module timeout")
    if step == 1:
        raise ConnectionError("builtin connection")
    if step == 2:
        raise BrokenPipeError("builtin pipe")
    if step == 3:
        raise ProtocolError("protocol")
