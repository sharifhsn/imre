import math


def emit(value: float) -> float:
    print("operand", value)
    return value


def check(x: float, y: float) -> None:
    z = complex(x, y)
    offset = 1.5j
    print(z.real, z.imag, abs(z), abs(z) <= 2, abs(z) < 1.0)
    initial = z
    z = z**2 + offset
    print(z.real, z.imag, initial.real, initial.imag)
    z = -z - offset
    print(z.real, z.imag, abs(z))
    print((initial**2).imag, math.copysign(1.0, (initial**2).imag))


def boundaries(x: float, y: float) -> None:
    previous = complex(4, -6)
    v = complex(x, y)
    try:
        print(abs(v))
    except OverflowError as error:
        print(str(error))
    try:
        previous = v**2
    except OverflowError as error:
        print(str(error))
    print(previous.real, previous.imag)


def iterate(x: float, y: float) -> None:
    position = 0j
    step = complex(x, y)
    count = 0
    while abs(position) <= 2 and count < 120:
        position = position**2 + step
        count += 1
    print(count, position.real, position.imag)


def threshold(x: float, y: float) -> None:
    point = complex(x, y)
    print(abs(point) < 2, abs(point) <= 2.0, abs(point) > 2, abs(point) >= 2.0)


for edge in [1.9999999999999998, 2.0, 2.0000000000000004, 3.0, 1e200]:
    threshold(edge, -0.0)
    threshold(edge, 1.0e-7)
threshold(float("nan"), 0.0)
threshold(float("inf"), 0.0)
for real in [-2.0, -0.0, 0.0, 1.5, 2.0000000000000004]:
    for imag in [-1.0, -0.0, 0.0, 0.125]:
        check(real, imag)
        iterate(real, imag)
boundaries(1.0e154, 1.0e154)
boundaries(1.5e308, -1.5e308)
boundaries(float("nan"), 1.0)
boundaries(float("inf"), float("nan"))
print(complex(emit(2.0), emit(3.0)).real)
print(abs(complex(emit(4.0), emit(5.0))))
