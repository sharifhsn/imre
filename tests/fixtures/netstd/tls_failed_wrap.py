"""A failed wrap_socket closes the connection: nothing can follow in cleartext.

The program connects to its own listener, whose accepted side has already queued
bytes that are not TLS, so the handshake fails.
"""
import socket
import ssl

listener = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
listener.bind(("127.0.0.1", 0))
listener.listen(2)
address = ("127.0.0.1", listener.getsockname()[1])
context = ssl.create_default_context()

# A wrap that is refused before the handshake leaves the socket as it was.
plain = socket.create_connection(address, 5)
waiting, _ = listener.accept()
try:
    context.wrap_socket(plain)
    print("wrapped without a server name")
except ValueError as error:
    print("ValueError:", error)
print("still open:", plain.fileno() >= 0)
plain.sendall(b"ping")
print(waiting.recv(4))
plain.close()
waiting.close()

sock = socket.create_connection(address, 5)
peer, _ = listener.accept()
peer.sendall(b"HTTP/1.1 400 Bad Request\r\n\r\n")
try:
    context.wrap_socket(sock, server_hostname="localhost")
    print("handshake succeeded")
except ssl.SSLError:
    print("handshake failed: SSLError")
except OSError:
    print("handshake failed: OSError")
print("fileno after the failed wrap:", sock.fileno())
try:
    sock.sendall(b"Authorization: Bearer SECRET\r\n")
    print("cleartext sent on the socket whose TLS handshake failed")
except OSError as error:
    print("plain socket unusable: errno " + str(error.errno))

peer.settimeout(1)
seen = b""
try:
    while True:
        chunk = peer.recv(4096)
        if not chunk:
            break
        seen += chunk
except OSError:
    pass
print("peer saw secret:", b"SECRET" in seen)
