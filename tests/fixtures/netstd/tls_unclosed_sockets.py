"""A wrapped socket dropped without close() releases its descriptor.

Arguments: <port> <cafile>.
# rlimit-nofile: 64
"""
import socket
import ssl
import sys

port = int(sys.argv[1])
context = ssl.create_default_context()
context.load_verify_locations(sys.argv[2])


def fetch() -> None:
    sock = socket.create_connection(("127.0.0.1", port), 10)
    tls = context.wrap_socket(sock, server_hostname="localhost")
    tls.sendall(b"ping\r\n")


def refused() -> None:
    sock = socket.create_connection(("127.0.0.1", port), 10)
    try:
        context.wrap_socket(sock, server_hostname="example.org")
    except ssl.SSLError:
        pass


count = 0
try:
    for _ in range(150):
        fetch()
        refused()
        count += 1
    print("opened", count, "pairs of connections")
except OSError as error:
    print("failed after", count, "pairs:", error)
