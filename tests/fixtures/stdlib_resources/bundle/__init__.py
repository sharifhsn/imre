import atexit
from importlib.resources import as_file, files

_CONTEXT = None
_PATH = None
_COUNT = None


def release() -> None:
    _CONTEXT.__exit__(None, None, None)
    print("released")


def report() -> None:
    print("reported")


def where() -> str:
    global _CONTEXT, _PATH, _COUNT
    if _PATH is None:
        _CONTEXT = as_file(files("bundle").joinpath("data.txt"))
        _PATH = str(_CONTEXT.__enter__())
        _COUNT = 0
        _COUNT += 1
        atexit.register(report)
        atexit.register(release)
    return _PATH


def contents() -> str:
    return files("bundle").joinpath("data.txt").read_text(encoding="ascii")
