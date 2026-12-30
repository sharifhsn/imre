def fn(**settings: int) -> int:
    return len(settings)



try:
    print(fn(**{"self":2}))
except TypeError as e:
    print(str(e))
