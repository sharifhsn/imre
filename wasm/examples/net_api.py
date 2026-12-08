"""The high-level network APIs against the HTTP server given as HOST PORT PATH."""

import http.client
import socket
import urllib.request
from sys import argv


def main() -> None:
    host = argv[1]
    port = int(argv[2])
    path = argv[3]

    print(socket.gethostbyname("127.0.0.1"))
    for family, kind, proto, canonical, address in socket.getaddrinfo(
        "127.0.0.1", port, socket.AF_INET, socket.SOCK_STREAM
    ):
        print(family == socket.AF_INET, kind == socket.SOCK_STREAM, address[0], address[1] == port)

    connection = socket.create_connection((host, port), timeout=5.0)
    connection.settimeout(2.5)
    connection.sendall(b"HEAD " + path.encode() + b" HTTP/1.0\r\n\r\n")
    print(connection.recv(12))
    connection.settimeout(None)
    connection.close()

    client = http.client.HTTPConnection(host, port, timeout=5)
    client.request("GET", path)
    response = client.getresponse()
    body = response.read()
    print(response.status, response.reason, len(body) > 0)
    client.close()

    with urllib.request.urlopen("http://" + host + ":" + str(port) + path, timeout=5) as page:
        print(page.status, len(page.read()) > 0)


main()
