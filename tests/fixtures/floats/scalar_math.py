import math
from math import gcd, isclose, lcm, log


def later() -> float:
    print("later")
    return 3.0


print(math.e, math.pi, math.tau)
print(math.copysign(1, math.ulp(-math.nan)), math.copysign(1, math.pow(-math.nan, 1)))
print(math.copysign(1, math.remainder(-math.nan, math.nan)))
print(gcd(), lcm(), gcd(-9), lcm(-11), gcd(-4, 0, 6), lcm(5, 8, 6))
print(gcd(2**91, 2**73), lcm(2**61 - 1, 4), lcm(0, -2**83))
print(math.isqrt(0), math.isqrt(2**128 - 1))
print(math.ceil(-1.2), math.floor(-1.2), math.trunc(-1.2), math.floor(2**100 + 1))
print(math.log2(2**1200), isclose(log(10**500, 10), 500))
print(isclose(abs_tol=0.25, b=1, a=1.25), isclose(1.25, 1, rel_tol=0.1))
print(isclose(math.inf, math.inf), isclose(math.nan, math.nan))
print(math.remainder(-7, 2), math.remainder(6, 4), math.remainder(-2, 1))
print(math.pow(0, -math.inf), math.pow(-0.0, 3), math.atan2(-0.0, -1))
print(math.fma(1.0 + 2.22e-16, 1.0 - 2.22e-16, -1))
print(math.acosh(2), math.atanh(0.5), math.asinh(0.5))
print(math.cosh(1), math.sinh(1), math.tanh(1), math.tan(0.5), math.exp(1))
print(math.ldexp(1.0, -1074), math.ldexp(-1.0, -(10**50)))
print(math.nextafter(0, 1), math.nextafter(1, 0, steps=4))
print(math.nextafter(1, 3, steps=10**50), math.nextafter(-0.0, 0.0, steps=0))
print(math.nextafter(-5e-324, 1, steps=1), math.nextafter(-5e-324, 1, steps=2))
print(math.nextafter(5e-324, -0.0), math.nextafter(5e-324, -0.0, steps=1))
for x in [0.0, -0.0, -7.5, 5e-324, 1.7976931348623157e308, math.inf, -math.inf, math.nan]:
    print(math.isfinite(x), math.isinf(x), math.isnan(x), math.ulp(x))
    m, e = math.frexp(x)
    print(m, e, math.modf(x))

try:
    print(math.fma(10**400, later(), later()))
except OverflowError as exc:
    print(str(exc))
try:
    print(math.fma(0, math.inf, 1))
except ValueError as exc:
    print(str(exc))
try:
    print(math.fma(1e308, 2, -1))
except OverflowError as exc:
    print(str(exc))
try:
    print(isclose(1, 1, abs_tol=-1))
except ValueError as exc:
    print(str(exc))
try:
    print(math.acosh(-1))
except ValueError as exc:
    print(str(exc))
try:
    print(math.atanh(1))
except ValueError as exc:
    print(str(exc))
try:
    print(math.pow(-1, 0.5))
except ValueError as exc:
    print(str(exc))
try:
    print(math.isqrt(-1))
except ValueError as exc:
    print(str(exc))
try:
    print(math.ceil(math.nan))
except ValueError as exc:
    print(str(exc))
try:
    print(math.floor(math.inf))
except OverflowError as exc:
    print(str(exc))
try:
    print(math.ldexp(1, 10**100))
except OverflowError as exc:
    print(str(exc))
try:
    print(log(3, 1))
except ZeroDivisionError as exc:
    print(str(exc))
try:
    print(math.nextafter(1, 1, steps=-1))
except ValueError as exc:
    print(str(exc))
