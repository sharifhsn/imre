from array import array

import retainer


def after_write(data: array[float]) -> array[float]:
    assert data[3] == 42.0
    return data


def reenter(length: int) -> int:
    # Run a second argument parser before the outer one reads its remaining inputs.
    retainer.write_cell(0, 2, length)
    return length


def prepare() -> None:
    base = array("d", [1.0, 2.0, 3.0, 4.0, 5.0, 6.0])
    matrix = memoryview(base).cast("B").cast("d", [2, 3])
    retainer.pin_grid(base, matrix)
    # Keyword binding must pass base first while evaluating matrix first.
    alias = retainer.pin_grid(matrix=retainer.write_cell(1, 0, 42), base=after_write(base))
    assert alias is base
    assert retainer.holds_grid(matrix) == 1
    assert retainer.holds_grid(memoryview(base)) == 0
    assert retainer.write_cell(1, 0, 42) is matrix
    assert alias[3] == 42.0
    assert base[3] == 42.0

    try:
        retainer.test_rollback(base, reenter, matrix, b"readonly")
    except BufferError as error:
        print(str(error))
    else:
        raise AssertionError("writable request accepted immutable bytes")
    assert base[2] == 48.0


prepare()
# Only grid.obj still owns the exporter and its shape, strides and data.
last = retainer.write_cell(0, 2, 7)
expected = array("d", [1.0, 2.0, 7.0, 42.0, 5.0, 6.0])
assert last.tobytes() == expected.tobytes()
assert retainer.byte_view(last.cast("B")).tobytes() == expected.tobytes()
