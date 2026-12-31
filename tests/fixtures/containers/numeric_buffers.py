from __future__ import annotations

from array import array


def matrix() -> memoryview[float]:
    # The returned view must not depend on the source list, shape list or
    # either of the temporary views.
    values = [float(x) for x in range(8)]
    shape = [2, 4]
    view = memoryview(array("d", values)).cast("B").cast("d", shape=shape)
    values[0] = 100.0
    shape[0] = 100
    return view


def reshape(shape: list[int]) -> None:
    data = array("f", [0.1, -0.0, 0.3, 1.0])
    try:
        view = memoryview(data).cast("B").cast("f", shape)
        print(len(view), repr(view.tobytes()))
    except TypeError as e:
        print("layout", str(e))
    except ValueError as e:
        print("shape", str(e))
    except OverflowError as e:
        print("overflow", str(e))


def read(data: array[float], index: int) -> None:
    try:
        print(data[index])
    except IndexError as e:
        print(str(e))


temporary = matrix()
print(len(temporary), repr(temporary.tobytes()))
for i in [-3, -2, -1, 0, 1, 2, 1 << 100]:
    read(array("f", [0.1, -0.0]), i)
    read(array("d", [0.1, -0.0]), i)
for dims in [[1, 4], [2, 2], [4], [2, 3], [0], [-1], [1 << 100], [1 << 62]]:
    reshape(dims)
reshape([4] + [1] * 63)
reshape([4] + [1] * 64)

empty: list[float] = []
empty_view = memoryview(array("d", empty)).cast("B")
print(len(empty_view), repr(empty_view.tobytes()))
try:
    empty_view.cast("d", [1, 1])
except TypeError as e:
    print(str(e))

scalar = memoryview(array("d", [1.0])).cast("B").cast("d", [])
print(len(scalar.cast("B")), repr(scalar.tobytes()))
try:
    print(len(scalar))
except TypeError as e:
    print(str(e))
