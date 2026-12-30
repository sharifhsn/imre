class Archive:
    """Owner key"""
    def __init__(self, n: int = 1) -> None:
        self.n = n


a = Archive()
for i in range(3):
    try:
        del a.__doc__
    except AttributeError as err:
        print(i, str(err))
    if i == 0:
        a.__doc__ = None
    print(a.__doc__)
