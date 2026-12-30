"""Shared buffers, late arithmetic errors and unpacking guards."""


def step(rows: list[tuple[list[float], list[float], float]], n: int) -> None:
    for _ in range(n):
        for (x, y), out, scale in rows:
            factor = scale * (x * x + y * y) ** -1.5
            out[0] += x * factor
            out[1] -= y * factor


def run(source: list[float], target: list[float], n: int) -> None:
    values = [3.0, 4.0]
    try:
        step([(values, values, 1.0), (source, target, -2.0)], n)
    except ValueError:
        print("unpack")
    except IndexError:
        print("index")
    except ZeroDivisionError:
        print("zero")
    except OverflowError:
        print("range")
    print(values, source, target)


for count in [-1, 0, 1, 4, 8]:
    run([6.0, -2.0], [0.0, 0.0, 1.0, 3.0], count)
    run([0.0, -0.0], [], count)
    run([0.0, 0.0], [0.0, 0.0], count)
    run([1.0e-145, 0.0], [1.0, 1.0], count)
    run([1.0], [0.0, 0.0], count)
    run([1.0, 2.0], [0.0], count)
    run([1.0, 2.0, 3.0], [0.0, 0.0], count)
    shared = [1.0, 2.0]
    run(shared, shared, count)
    rows = [([2.0, -3.0], shared, 0.5)] * 33
    step(rows, count)
    print(shared)
