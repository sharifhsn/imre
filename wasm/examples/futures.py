# concurrent.futures.ThreadPoolExecutor: submit, result, done, shutdown and
# `with`, plus a failing call whose exception result() raises again.
import threading
import time
from concurrent.futures import ThreadPoolExecutor


def square(x: int) -> int:
    return x * x


def total(values: list[int]) -> int:
    return sum(values)


def slow(seconds: float) -> str:
    time.sleep(seconds)
    return threading.current_thread().name.split("_")[0]


def fails(n: int) -> int:
    raise ValueError(f"bad {n}")


with ThreadPoolExecutor(max_workers=4) as pool:
    futures = [pool.submit(square, i) for i in range(8)]
    print([f.result() for f in futures])
    print(pool.submit(total, [1, 2, 3]).result())
    print(all(f.done() for f in futures))

pool = ThreadPoolExecutor(max_workers=3, thread_name_prefix="worker")
start = time.time()
names = [pool.submit(slow, 0.2) for _ in range(3)]
print([f.result() for f in names])
print("overlapped", time.time() - start < 0.5)
failing = pool.submit(fails, 7)
try:
    failing.result()
except ValueError as error:
    print("raised", error)
pool.shutdown()
try:
    pool.submit(square, 1)
except RuntimeError as error:
    print("after shutdown:", error)

pending = ThreadPoolExecutor(max_workers=1)
late = pending.submit(slow, 0.3)
try:
    late.result(timeout=0.01)
except TimeoutError:
    print("timed out", late.done())
print(late.result())
pending.shutdown(wait=True)
print("done")
