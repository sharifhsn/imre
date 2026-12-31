class Archive:
    """Owner key
        foo
         π
      """
    def __init__(self, n: int = 1) -> None:
        self.n = n


a = Archive()
b = Archive()
print(Archive.__doc__, a.__doc__, b.__doc__)
a.__doc__ = "manual"
print(a.__doc__, b.__doc__, Archive.__doc__)
a.__doc__ = None
print(a.__doc__, b.__doc__)
del a.__doc__
print(a.__doc__, Archive.__doc__)
