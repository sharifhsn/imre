import random
import threading


def draw() -> None:
    print(int(random.random() * 1000000))


random.seed(741)
draw()
thread = threading.Thread(target=draw)
thread.start()
thread.join()
draw()
