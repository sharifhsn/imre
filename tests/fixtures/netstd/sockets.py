"""Client sockets: resolution, timeouts, create_connection, shutdown and makefile."""
import socket
import sys

port = int(sys.argv[1])
port6 = int(sys.argv[2])


def exchange(sock: socket.socket, path: str) -> bytes:
    sock.sendall(("GET " + path + " HTTP/1.1\r\nHost: localhost\r\n\r\n").encode())
    data = b""
    while True:
        chunk = sock.recv(4096)
        if not chunk:
            break
        data += chunk
    return data


def show(timeout: float | None) -> None:
    if timeout is None:
        print("blocking")
    else:
        print(timeout)


print(socket.gethostbyname("127.0.0.1"), socket.gethostbyname("localhost"))
print(socket.inet_aton("127.0.0.1"), socket.inet_aton("10.1"), socket.inet_ntoa(b"\x7f\x00\x00\x01"))
try:
    socket.inet_aton("not an address")
except OSError as error:
    print("OSError", error)
try:
    socket.inet_ntoa(b"abc")
except OSError as error:
    print("OSError", error)
print(socket.has_ipv6, socket.AF_INET6 != socket.AF_INET, socket.AF_UNSPEC)
print(socket.getdefaulttimeout())

rows = socket.getaddrinfo("127.0.0.1", port, socket.AF_INET, socket.SOCK_STREAM)
print(len(rows))
for family, kind, proto, canonname, address in rows:
    print(family == socket.AF_INET, kind == socket.SOCK_STREAM, proto, canonname, address[0], address[1] == port)

sock = socket.create_connection(("127.0.0.1", port), timeout=5)
show(sock.gettimeout())
sock.settimeout(None)
show(sock.gettimeout())
sock.settimeout(2.5)
show(sock.gettimeout())
sock.settimeout(3)
show(sock.gettimeout())
print(exchange(sock, "/timeout"))
sock.close()

sock = socket.create_connection(("localhost", port))
show(sock.gettimeout())
sock.sendall(b"GET /file HTTP/1.1\r\n\r\n")
reader = sock.makefile("rb")
sock.close()
print(reader.readline())
print(reader.readline(5), reader.readline(100))
print(reader.readline(), reader.read(3), reader.read1(4))
print(reader.read())
print(reader.read(), reader.readline(), reader.closed)
reader.close()
reader.close()
print(reader.closed)
try:
    reader.read()
except ValueError as error:
    print("ValueError", error)

with socket.create_connection(("127.0.0.1", port), 5.0) as sock:
    sock.sendall(b"GET /with HTTP/1.1\r\n\r\n")
    with sock.makefile("rb") as reader:
        print(reader.readline())
        print(reader.read1(8))
    print(reader.closed)

sock = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
sock.connect(("127.0.0.1", port))
sock.sendall(b"GET /shutdown HTTP/1.1\r\n\r\n")
print(sock.recv(4))
total = 0
while True:
    chunk = sock.recv(64)
    if not chunk:
        break
    total += len(chunk)
print(total)
sock.shutdown(socket.SHUT_RDWR)
sock.close()

sock = socket.create_connection(("127.0.0.1", port), timeout=0.2)
try:
    sock.recv(1)
except socket.timeout as error:
    print("timeout", error)
try:
    sock.recv(1)
except TimeoutError as error:
    print("TimeoutError", error)
sock.close()

try:
    socket.getaddrinfo("no-such-host.invalid", 80)
except socket.gaierror:
    print("gaierror")
try:
    socket.create_connection(("no-such-host.invalid", 80), timeout=2)
except OSError:
    print("unresolved")

listener = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
listener.bind(("127.0.0.1", 0))
closed_port = listener.getsockname()[1]
listener.close()
try:
    socket.create_connection(("127.0.0.1", closed_port), timeout=2)
except ConnectionRefusedError:
    print("refused")

sock = socket.create_connection(("127.0.0.1", port), 5, ("127.0.0.1", 0))
print(sock.getsockname()[0], exchange(sock, "/source"))
sock.close()

if port6:
    rows = socket.getaddrinfo("::1", port6, socket.AF_INET6, socket.SOCK_STREAM)
    for row in rows:
        print(row[0] == socket.AF_INET6, row[4][0], row[4][1] == port6)
    sock = socket.socket(socket.AF_INET6, socket.SOCK_STREAM)
    sock.connect(("::1", port6))
    print(sock.getsockname()[0], exchange(sock, "/v6"))
    sock.close()
    sock = socket.create_connection(("::1", port6), 5)
    print(exchange(sock, "/v6-create"))
    sock.close()
print("done")
