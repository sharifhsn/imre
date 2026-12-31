"""Lengths, truth, inherited overrides, argument order and exceptions."""


class Bucket:
    count: int

    def __init__(self, count: int) -> None:
        self.count = count

    def __len__(self) -> int:
        print("length", self.count)
        return self.count


class Double(Bucket):
    def __len__(self) -> int:
        return self.count * 2


class Enabled(Bucket):
    def __bool__(self) -> bool:
        print("truth")
        return True


def show(bucket: Bucket) -> None:
    print(len(bucket), bool(bucket))
    if bucket:
        print("nonempty")


def invalid(bucket: Bucket) -> None:
    try:
        print(len(bucket))
    except ValueError:
        print("negative length")
    except OverflowError:
        print("long length")
    try:
        if bucket:
            print("truthy")
    except ValueError:
        print("negative truth")
    except OverflowError:
        print("long truth")


show(Bucket(0))
show(Bucket(2))
show(Double(3))
show(Enabled(0))
invalid(Bucket(-1))
invalid(Bucket(1 << 70))
