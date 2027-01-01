import sys as runtime
from sys import version_info as current


def supported() -> bool:
    return (3, 14) < current and current < (3, 15)


print(supported())
print(current == (3, 14), current != (3, 14))
print(current <= (3, 14), current >= (3, 14))
print(current < (3, 15, 0), current > (3,), () < current)
print((3, 11, 5) <= runtime.version_info, (3, 15) >= runtime.version_info)
print("yes" if runtime.version_info > (3, 14) else "no")


def micro() -> int:
    print("evaluated")
    return 5


print(runtime.version_info < (99, 1, micro()))
print((1, 0, micro()) < runtime.version_info)
