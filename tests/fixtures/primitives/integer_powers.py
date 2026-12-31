def observe(n: int) -> int:
    print(n)
    return n


print(2**128)
print((-2)**129)
print(0**0)
print((-1)**340282366920938463463374607431768211457)
print(True**False)
print(observe(-2)**-3)
print(3**abs(observe(-4)))
print(pow(3, 72, None))
print(pow(base=2, exp=-4))
print(pow(mod=observe(-13), exp=observe(-3), base=observe(2)))
print(pow(0, -9, 1))
print(pow(0, -9, -1))
print(pow(4, 0, -9))

# The same integer operations used to check sys.hash_info.modulus in test_sys.
prime = 2305843009213693951
print(pow(2 - prime, 61, -prime))
print(pow(-(1 << 62), 2, -(1 << 62)))
for x in range(1, 100):
    if pow(x, prime - 1, prime) != 1:
        raise AssertionError(x)

for modulus in [0, -4, 18]:
    try:
        print(pow(6, -1, modulus))
    except ValueError as error:
        print(str(error))

try:
    print(0**-1)
except ZeroDivisionError as error:
    print(str(error))

# Exercise offsets at both ends of the signed range, inside and outside
# the range of a two-word integer.
for n in [0, 1, -1, 2**63, 2**64 - 1, -(2**127), 2**127 - 1, 2**256]:
    print(n - 2**63, n + 9223372036854775807, n + 2**63)
print(0**0, (-2)**63, (-2)**64)
