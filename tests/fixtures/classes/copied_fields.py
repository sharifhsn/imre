class Packet:
    def __init__(self, word: str) -> None:
        self.word = word

    def set_size(self) -> None:
        self.size = 0
        self.size += len(self.word)


class Queue:
    def copy(self, packet: Packet) -> None:
        packet.previous = packet.size
        packet.saved = packet.word
        packet.previous -= 1


def check() -> None:
    q = Queue()
    a = Packet("hello")
    b = Packet("world")
    a.set_size()
    q.copy(a)
    a.word = "changed"
    print(a.previous, a.saved)
    try:
        q.copy(b)
    except AttributeError as error:
        print(str(error))
    try:
        print(b.previous)
    except AttributeError as error:
        print(str(error))


check()
