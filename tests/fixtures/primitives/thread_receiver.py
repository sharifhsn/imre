import threading


class Worker:
    def __init__(self, name: str) -> None:
        self.name = name

    def run(self) -> None:
        print(self.name)


def start() -> None:
    worker = Worker("thread")
    thread = threading.Thread(target=worker.run)
    thread.start()
    thread.join()


start()
