class Archive:
    """Tiny"""
    __slots__ = ()


class Parcel(Archive):
    """Fixed"""
    __slots__ = ()


def change(record: Archive, value: str | None) -> None:
    print("before", record.__doc__)
    try:
        record.__doc__ = value  # ty: ignore[missing-slot]
        print("set", record.__doc__)
        del record.__doc__
    except AttributeError as e:
        print("error", str(e))
    print("end", record.__doc__)


a = Archive()
b = Parcel()
change(a, "parent")
change(b, "child")
change(b, None)
print(a.__doc__, b.__doc__, Archive.__doc__, Parcel.__doc__)
