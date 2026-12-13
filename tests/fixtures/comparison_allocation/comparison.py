from collections import OrderedDict
from dataclasses import dataclass
import sys


# Comparing a Prefix leaves two siblings pending, exactly filling the inline
# scratch space. A Frame or a mapping key adds one more and must allocate.
type Prefix = tuple[tuple[tuple[int, int], int], int]
type Key = tuple[Prefix, int]


def prefix(n: int) -> Prefix:
    return (((n, 4), 5), 6)


@dataclass(slots=True)
class Frame:
    field: Prefix
    tail: int


def direct(left: Frame, right: Frame) -> str:
    try:
        return str(left == right)
    except MemoryError as error:
        return repr(error) + "|" + str(error)


def boxed(left: object, right: object) -> str:
    try:
        return str(left == right)
    except MemoryError as error:
        return repr(error) + "|" + str(error)


def mapping(ordered: bool, n: int) -> None:
    left: OrderedDict[Key, int] = OrderedDict()
    right: dict[Key, int] = {}
    if ordered:
        right = left.copy()
    left[(prefix(n), n)] = 7
    right[(prefix(n), n)] = 7
    try:
        print(left == right)
    except MemoryError as error:
        print(repr(error) + "|" + str(error))
    print(len(left))
    print(len(right))
    print(left[(prefix(n), n)])
    print(right[(prefix(n), n)])
    print(left == right)


left = int(sys.argv[2])
right = int(sys.argv[2])
if sys.argv[1] == "direct":
    print(direct(Frame(prefix(left), 7), Frame(prefix(right), 7)))
elif sys.argv[1] == "inline":
    print(prefix(left) == prefix(right))
elif sys.argv[1] == "boxed":
    print(boxed(((((((left, 4), 5), 6), 7), 8), 9), ((((((right, 4), 5), 6), 7), 8), 9)))
elif sys.argv[1] == "ordered" or sys.argv[1] == "plain":
    mapping(sys.argv[1] == "ordered", left)
else:
    print(boxed(1, 2))
