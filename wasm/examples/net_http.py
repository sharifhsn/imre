"""HTTP/1.1 over wasi:sockets: GET a page from the server given as HOST PORT PATH."""

import socket
from sys import argv


def main() -> None:
    host = argv[1]
    port = int(argv[2])
    path = argv[3]
    connection = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    connection.connect((host, port))
    request = "GET " + path + " HTTP/1.1\r\nHost: " + host + "\r\nConnection: close\r\n\r\n"
    connection.sendall(request.encode())
    response = b""
    chunk = connection.recv(65536)
    while chunk:
        response += chunk
        chunk = connection.recv(65536)
    connection.close()
    text = response.decode()
    lines = text.split("\r\n")
    print(lines[0])
    print(len(response), "bytes")


main()
