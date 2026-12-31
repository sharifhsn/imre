def reset(divisor: int):
    global value
    value = -1
    return divisor


value = 1 << 100
value += 3
value //= reset(2)
print(value)

try:
    value //= reset(0)
except ZeroDivisionError:
    print(value)
