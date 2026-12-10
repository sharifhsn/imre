# No shadowing here: these names are the builtins.
def builtin_timeout() -> None:
    raise TimeoutError("builtin timeout")


def builtin_reset() -> None:
    raise ConnectionResetError("builtin reset")


def is_builtin_timeout(error: BaseException) -> bool:
    return isinstance(error, TimeoutError)
