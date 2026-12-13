import math

for x in [-2.5, -1.5, -0.5, -0.0, 0.5, 1.5, 2.5, 3.5, 0.49999999999999994, 1e300]:
    print(round(x))
for exceptional in [math.inf, -math.inf, math.nan]:
    try:
        print(round(exceptional))
    except OverflowError as overflow:
        print(str(overflow))
    except ValueError as invalid:
        print(str(invalid))

for base in [-math.inf, -2.0, -1.0, -0.0, 0.0, 0.5, 1.0, math.inf, math.nan]:
    for exponent in [-1075, -3, -2, 0, 2, 3, 1024, 9007199254740993, 10**400]:
        try:
            print(base ** exponent)
        except ZeroDivisionError as zero:
            print(str(zero))
        except OverflowError as too_large:
            print(str(too_large))
            print(repr(too_large.args))

print(math.copysign(1.0, (-math.nan) ** 2))
print(pow(exp=-3, base=-4.5))
print(round(0.5 ** 7 * 960.0))
