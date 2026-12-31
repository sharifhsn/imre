class Archive:
    """Owner key"""
    note = 0
    def __init__(self, n: int = 1) -> None:
        self.n = n


a = Archive()
a.note = 72
a.__doc__ = "x"
print(a.__doc__, a.note)
del a.note
print(a.__doc__, a.note)
del a.__doc__
print(a.__doc__, a.note)
