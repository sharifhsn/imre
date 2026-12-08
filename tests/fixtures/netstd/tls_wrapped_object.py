"""wrap_socket returns a new socket that owns the connection.

Arguments: <port> <cafile>.
"""
import socket
import ssl
import sys

port = int(sys.argv[1])
context = ssl.create_default_context()
context.load_verify_locations(sys.argv[2])
sock = socket.create_connection(("127.0.0.1", port), 5)
tls = context.wrap_socket(sock, server_hostname="localhost", do_handshake_on_connect=False)
print("version before handshake is None:", tls.version() is None)
tls.do_handshake()
version = tls.version()
print("version after handshake:", version is not None and version.startswith("TLSv1."))
print("same object:", tls is sock)
print("plain fileno after wrap:", sock.fileno())
print("wrapped fileno is open:", tls.fileno() >= 0)
try:
    copy = tls.dup()
    copy.sendall(b"cleartext through the duplicate\r\n")
    print("dup returned a cleartext socket on the TLS connection")
    copy.close()
except NotImplementedError:
    print("dup refused: NotImplementedError")
try:
    sock.sendall(b"cleartext through the original\r\n")
    print("the original socket still sends")
except OSError as error:
    print("original socket unusable: errno " + str(error.errno))
sock.close()
try:
    tls.sendall(b"still encrypted\r\n")
    print("sent over TLS after closing the original socket")
except OSError as error:
    print("TLS socket closed with the original: errno " + str(error.errno))
tls.close()
print("version after close is None:", tls.version() is None)
