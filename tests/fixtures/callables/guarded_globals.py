class A:
    def read(self) -> int:
        return 3


def select(flag: bool) -> A | None:
    if flag:
        return A()
    return None


saved = select(True)
missing = select(False)
if saved is not None:
    print(saved.read())
    if missing is None:
        print(saved.read(), "empty")
    else:
        print(missing.read())
else:
    print("absent")
if None is saved:
    print("not reached")
else:
    print(saved.read())
print(saved.read() if saved is not None else -1)
print(-1 if missing is None else missing.read())


def read_saved() -> int:
    if saved is not None:
        return saved.read()
    return -1


print(read_saved())


def late() -> int:
    return 2


print(late())
