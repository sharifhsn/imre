"""Two threads hand control back and forth through two Locks."""
import threading

ROUNDS = 20000
ping = threading.Lock()
pong = threading.Lock()
ping.acquire()
pong.acquire()
seen: list[int] = []


def player() -> None:
    for i in range(ROUNDS):
        ping.acquire()
        seen.append(i)
        pong.release()


def main() -> None:
    t = threading.Thread(target=player)
    t.start()
    for _ in range(ROUNDS):
        ping.release()
        pong.acquire()
    t.join()
    print(len(seen), sum(seen))


main()
