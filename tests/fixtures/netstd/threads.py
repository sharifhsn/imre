"""threading locks and identifiers on the main thread."""
import threading

lock = threading.Lock()
print(lock.locked())
with lock:
    print(lock.locked())
print(lock.locked())
print(lock.acquire(), lock.locked())
lock.release()
print(lock.locked())
print(lock.acquire(blocking=False), lock.locked())
lock.release()
print(lock.acquire(True, 1.5), lock.locked())
lock.release()

rlock = threading.RLock()
with rlock:
    with rlock:
        print("nested")
    print(rlock.acquire())
    rlock.release()
print(rlock.acquire(False))
rlock.release()


def add(guard: threading.RLock, total: int, amount: int) -> int:
    with guard:
        return total + amount


print(add(rlock, 2, 3))

ident = threading.get_ident()
print(ident == threading.get_ident(), ident != 0, isinstance(ident, int))
