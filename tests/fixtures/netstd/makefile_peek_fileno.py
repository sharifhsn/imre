"""socket.makefile("rb"): peek, fileno and the io.BufferedReader annotation."""
import io
import socket


def first_line(reader: io.BufferedReader) -> bytes:
    return reader.readline()


def held(reader: io.BufferedReader | None) -> bool:
    return reader is not None


with socket.socket() as listener, socket.socket() as client:
    listener.bind(("127.0.0.1", 0))
    listener.listen(1)
    client.connect(listener.getsockname())
    peer, _ = listener.accept()
    reader = peer.makefile("rb")
    print(reader.fileno() == peer.fileno(), held(reader), held(None))
    client.sendall(b"one\ntwo\nthree")
    # peek fills the buffer at most once and does not move the position.
    peeked = reader.peek()
    print(b"one\ntwo\nthree"[:len(peeked)] == peeked, len(peeked) > 0)
    print(first_line(reader), reader.peek(1)[:3], reader.peek(100)[:3], reader.read(4))
    print(reader.peek()[:5], reader.read(5))
    client.shutdown(socket.SHUT_WR)
    print(reader.peek(), reader.read(), reader.peek())
    peer.close()
    print(reader.fileno() > 2, reader.closed)
    reader.close()
    print(reader.closed)
    for attempt in ("fileno", "peek"):
        try:
            if attempt == "fileno":
                reader.fileno()
            else:
                reader.peek()
        except ValueError as error:
            print(attempt, "ValueError", error)
