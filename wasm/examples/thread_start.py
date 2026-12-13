"""Start and join 2,000 threads one at a time: the cost of a thread's life."""
import threading

N = 2000
done: list[int] = []


def work(i: int) -> None:
    done.append(i)


def main() -> None:
    for i in range(N):
        t = threading.Thread(target=work, args=(i,))
        t.start()
        t.join()
    print(len(done), sum(done))


main()
