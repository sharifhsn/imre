"""A module that starts at a function-local import may itself import a module that
cannot be found: its start raises there, each time the import runs."""


def connect() -> str:
    from transport import Connection

    return Connection().name


def describe() -> str:
    try:
        import transport
    except ImportError as error:
        return f"unavailable: {error.name}"
    return transport.Connection().name


print("start")
for attempt in range(2):
    try:
        print(connect())
    except ModuleNotFoundError as error:
        print("not found:", error, error.name)
print(describe())
print("end")
