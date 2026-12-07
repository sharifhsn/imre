def fib(n: int) -> int:
    if n < 2:
        return n
    return fib(n - 1) + fib(n - 2)


def countdown(n: int):
    while n > 0:
        yield n
        n -= 1


print("hello from imre on wasm32-wasip1")
print("fib(20) =", fib(20))
print("countdown:", list(countdown(5)))
print("big:", 2**100)
