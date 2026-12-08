"""Threads, locks and join under Imre's global interpreter lock.

Output is deterministic: workers report through a shared list guarded by a
Lock, and the main thread prints after joining them.
"""
import threading
import time

results: list[int] = []
lock = threading.Lock()


def work(index: int, rounds: int) -> None:
    total = 0
    for i in range(rounds):
        total += i * index
    with lock:
        results.append(total)


def sleeper(seconds: float) -> None:
    time.sleep(seconds)


def failing() -> None:
    raise ValueError("boom in worker")


def main() -> None:
    workers = [threading.Thread(target=work, args=(i, 1000)) for i in range(4)]
    for worker in workers:
        worker.start()
    for worker in workers:
        worker.join()
    print(sorted(results))
    print(sum(results))

    named = threading.Thread(target=sleeper, args=(0.01,), name="napper", daemon=False)
    print(named.name, named.daemon, named.is_alive())
    named.start()
    named.join()
    print(named.is_alive())

    # Four 0.2 s sleeps overlap: sleeping releases the interpreter lock.
    began = time.time()
    sleepers = [threading.Thread(target=sleeper, args=(0.2,)) for _ in range(4)]
    for s in sleepers:
        s.start()
    for s in sleepers:
        s.join()
    print("overlapped", time.time() - began < 0.6)

    rlock = threading.RLock()
    with rlock:
        with rlock:
            print("reentrant", rlock.acquire(False))
            rlock.release()
    print(lock.locked(), lock.acquire(), lock.locked())
    lock.release()

    print(threading.current_thread().name)
    print(threading.get_ident() == threading.current_thread().ident)

    bad = threading.Thread(target=failing)
    bad.start()
    bad.join()
    print("after failing worker")


main()
