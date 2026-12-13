from collections.abc import Iterator


def fib(n: int) -> int:
    if n < 2:
        return n
    return fib(n - 1) + fib(n - 2)


def countdown(n: int) -> Iterator[int]:
    for i in range(n, 0, -1):
        yield i


print("hello from imre on wasm32-wasip1")
print("fib(20) =", fib(20))
for value in countdown(3):
    print("countdown", value)
print("big:", 2**100)
print("wide int:", 3 << 40)
