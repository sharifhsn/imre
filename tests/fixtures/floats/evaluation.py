from math import acos, asin, atan, erfc, log2, log10


def integer(label: str, value: int) -> int:
    print(label)
    return value


def floating(label: str, value: float) -> float:
    print(label)
    return value


def numeric(left: int, right: float) -> float:
    return left + right


def comparison(left: int, right: float) -> bool:
    return left < right


def optional(value: float | None, *, other: float | None = -0.0) -> float | None:
    return value if value is not None else other


print(integer("left", 2) + floating("right", 0.5))
print(floating("left float", 2.5) + integer("right int", 2))
print(
    integer("chain left", 1) < floating("chain middle", 1.5) < integer("chain last", 2)
)
print(
    floating("stopped left", 2.0)
    < integer("stopped middle", 1)
    < floating("must not run", 0.0)
)
print(numeric(right=floating("keyword right", 3.5), left=integer("keyword left", 1)))
print(comparison(9007199254740993, 9007199254740992.0))
print(comparison(9007199254740993, 9007199254740994.0))
saved = optional(None)
if saved is not None:
    print(saved)

huge = int("1" + "0")
for index in range(400):
    huge *= 10
try:
    print(integer("huge left", huge) + floating("right still evaluates", 1.0))
except OverflowError:
    print("mixed conversion failed")
try:
    print(floating("float left", 1.0) * integer("huge right", huge))
except OverflowError:
    print("reverse conversion failed")
print(huge / huge)
print(-huge / huge)
print(huge > float("inf"))
print(huge < float("inf"))
print(huge == float("nan"))
print(huge != float("nan"))

for fraction in (0.0, -0.0, 5e-324, -5e-324, 1.75, -1.75):
    truncated = int(fraction)
    print(truncated, truncated < fraction, fraction == truncated, fraction < truncated)

for boundary in (2**53, 2**62, 2**63, 2**100):
    for signed in (boundary, -boundary):
        exact = float(signed)
        print(int(exact), signed == exact, signed - 1 < exact, signed + 1 > exact)

for special in (float("inf"), float("-inf"), float("nan")):
    try:
        print(int(special))
    except OverflowError as error:
        print("overflow", str(error))
    except ValueError as error:
        print("value", str(error))

print(floating("real receiver", -0.0).real)
print(floating("imaginary receiver", float("nan")).imag)
try:
    print((1.0 / floating("imaginary divisor", 0.0)).imag)
except ZeroDivisionError:
    print("receiver raised")

print(floating("integer receiver", -0.0).is_integer())
for value in (2.0, -3.5, 5e-324, 1e308, float("inf"), float("-inf"), float("nan")):
    print(value.is_integer())

print(log10(floating("decimal logarithm receiver", 0.1)))
assert log10(10**1000) == 1000.0

print(log2(floating("logarithm receiver", 0.125)))
print(log2(5e-324))
print(log2(float("inf")))
print(log2(float("nan")))
for value in (-0.0, -2.5, float("-inf")):
    try:
        print(log2(value))
    except ValueError as error:
        print(str(error))

print(acos(floating("arc cosine receiver", -0.5)))
print(acos(True))
try:
    acos(2)
except ValueError as error:
    print(str(error))

print(asin(floating("arc sine receiver", -0.0)))
assert asin(-1) == -acos(False)
try:
    asin(2)
except ValueError as error:
    print(str(error))

print(atan(floating("arc tangent receiver", -0.0)))
assert atan(float("inf")) == 2.0 * atan(True)

assert erfc(-0.0) == 1.0
assert 0.0 < erfc(8) < 1e-28
