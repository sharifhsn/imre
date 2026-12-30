def show(values: list[float]) -> None:
    print(sum(values))


def mixed(values: list[object]) -> None:
    try:
        print(sum(values))  # ty: ignore[no-matching-overload]  # Also exercise invalid boxed entries.
    except OverflowError as exc:
        print(exc)
    except TypeError as exc:
        print(exc)


print(sum([1.0, 2.0]))
print(sum([1e20, 1.0, -1e20]))
show([])
show([-0.0, -0.0])
show([0.1, 0.2, -0.3])
mixed([])
mixed([True, 2, False, 5])
mixed([10**70, 1, -(10**70)])
mixed([1, 1e20, -1e20])
mixed([1e20, 1, -1e20])
mixed([2**80, -(2**80), 1e20, 1.0, -1e20])
mixed([1.5, 10**400])
mixed([10**400, 1.5])
mixed([1, None, 2])
mixed([1.0, "oops"])
