"""TCP over wasi:sockets: listen, connect, accept and echo on the loopback address."""

import socket


def main() -> None:
    server = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    server.bind(("127.0.0.1", 0))
    server.listen(1)
    port: int = server.getsockname()[1]
    client = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    client.connect(("127.0.0.1", port))
    conn, _ = server.accept()
    client.sendall(b"ping over sockets")
    data = conn.recv(100)
    print(data.decode())
    conn.sendall(data)
    print("echoed:", client.recv(100).decode())
    conn.close()
    client.close()
    # A host name is resolved through wasi:sockets/ip-name-lookup.
    named = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    named.connect(("localhost", port))
    print("connected to localhost by name")
    named.close()
    server.close()


main()
