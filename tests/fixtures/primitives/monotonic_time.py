import time
from time import monotonic_ns, perf_counter


def clocks() -> None:
    previous = time.monotonic()
    previous_ns = time.perf_counter_ns()
    for _ in range(4):
        current = perf_counter()
        current_ns = monotonic_ns()
        print(current >= previous, current_ns >= previous_ns)
        print(abs(current - current_ns / 1e9) < 60.0)
        previous = current
        previous_ns = current_ns


clocks()
