"""An import of a module that cannot be found raises where it runs, not before."""


def load() -> int:
    import absent_dependency

    return absent_dependency.VALUE


def load_member() -> int:
    from absent_package.inner import VALUE

    return VALUE


def never_called() -> int:
    import another_absent_dependency

    return another_absent_dependency.VALUE


def guarded() -> str:
    try:
        import absent_dependency
    except ImportError:
        return "no dependency"
    return "dependency " + absent_dependency.NAME


def counted(attempts: int) -> int:
    failures = 0
    for _ in range(attempts):
        try:
            from absent_package import helper
        except ModuleNotFoundError:
            failures += 1
            continue
        helper()
    return failures


print("start")
try:
    print(load())
except ModuleNotFoundError as error:
    print("not found:", error, error.name)
try:
    print(load_member())
except ImportError as error:
    print("import error:", error, error.name)
print(guarded())
print(counted(3))
print("end")
