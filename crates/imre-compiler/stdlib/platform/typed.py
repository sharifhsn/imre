def python_implementation() -> str:
    return _parse_version(sys.version, sys.platform)[0]


def python_version() -> str:
    return _parse_version(sys.version, sys.platform)[1]


def python_version_tuple() -> tuple[str, str, str]:
    parts = python_version().split(".")
    return parts[0], parts[1], parts[2]
