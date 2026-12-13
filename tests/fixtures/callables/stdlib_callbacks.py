import functools
import operator
from functools import partial, reduce
from operator import add

double_power = functools.partial(pow, 2)
print(double_power(5), double_power(-1), double_power.args)
print(functools.reduce(operator.add, [1, 2, 3]))


def base() -> int:
    print("base")
    return -2


def items() -> list[int]:
    print("items")
    return [8, 9]


def main() -> None:
    power = partial(pow, base())
    print(power.func is double_power.func)
    for exponent in [-1, 0, 3, 100]:
        result = power(exponent)
        if isinstance(result, int):
            print(result + 1)
        else:
            print(result + 0.25)
    zero = partial(pow, 0)
    try:
        print(zero(-1))
    except ZeroDivisionError:
        print("zero")

    print(reduce(add, items(), initial=base()))
    print(reduce(add, ["a", "b"], "c"))
    print(reduce(add, [1e16, -1e16, 1.0]))
    print(reduce(add, [], 5), reduce(add, [8]))
    try:
        print(reduce(add, []))
    except TypeError as error:
        print(str(error))


main()
