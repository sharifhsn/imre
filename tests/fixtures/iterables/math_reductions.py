from math import dist, fsum, hypot, prod

print(fsum([1e16, 1.0, -1e16]), fsum([1e-16, 1.0, 1e16]))
print(fsum([10, 4]), fsum((True, 0.5)), fsum([]))
print(fsum(i * 0.1 for i in range(10)))
inf = float("inf")
nan = float("nan")
for data in [[inf, nan], [inf, nan, -inf], [1e308, 1e308, -1e308]]:
    try:
        print(fsum(data))
    except ValueError as error:
        print(error)
    except OverflowError as error:
        print(error)


def pull(n: int) -> float:
    print(n)
    return 1e308


try:
    print(fsum(pull(i) for i in range(4)))
except OverflowError:
    print("stopped")

print(hypot(), hypot(-1), hypot(3, 4), hypot(2.0, 3, 6.0))
print(hypot(inf, nan), hypot(nan, 0.0), hypot(1e308, 1e308))
print(hypot(1e-320, 1e-320))
point = (True, 2.0, 2)
print(hypot(*point), dist(point, point))
print(dist([1, 2], (4, 6.0)), dist([], []))
try:
    print(dist([10**400], []))
except ValueError as error:
    print(error)


def product(values: list[float], start: int) -> None:
    print(prod(values, start=start), prod(values, start=1.0))


product([], 10**400)
product([2.5], 2)
print(prod([1, 2, 3], start=0.5), prod([1.0, 2.0, 3.0]))
print(prod((10**400, 0, 2.0)), prod(i / 10 for i in range(1, 8)))
