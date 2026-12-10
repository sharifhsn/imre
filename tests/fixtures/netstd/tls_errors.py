"""Certificate failures raise ssl.SSLCertVerificationError and close the connection.

Arguments: <port> <cafile> <unrelated cafile>.
# stderr-last: ssl.SSLCertVerificationError: [SSL: CERTIFICATE_VERIFY_FAILED] certificate verify failed: self-signed certificate
"""
import socket
import ssl
import sys

port = int(sys.argv[1])


def connect() -> socket.socket:
    return socket.create_connection(("127.0.0.1", port), 5)


trusting = ssl.create_default_context()
trusting.load_verify_locations(sys.argv[2])
tls = trusting.wrap_socket(connect(), server_hostname="localhost")
print("trusted certificate accepted:", tls.version() is not None)
tls.sendall(b"hello\r\n")
tls.close()

sock = connect()
try:
    trusting.wrap_socket(sock, server_hostname="example.org")
    print("wrong host name accepted")
except ssl.SSLCertVerificationError as error:
    print("wrong host name:", "certificate verify failed" in str(error))
print(sock.fileno())

wrong = ssl.create_default_context()
wrong.load_verify_locations(sys.argv[3])

sock = connect()
try:
    wrong.wrap_socket(sock, server_hostname="localhost")
    print("untrusted certificate accepted")
except ssl.SSLCertVerificationError as error:
    print("rejected:", str(error).startswith("[SSL: CERTIFICATE_VERIFY_FAILED] certificate verify failed"))
print(sock.fileno())

sock = connect()
try:
    wrong.wrap_socket(sock, server_hostname="localhost")
except ConnectionError:
    print("handled as a connection error")
except ssl.SSLError:
    print("rejected as SSLError")

sock = connect()
try:
    wrong.wrap_socket(sock, server_hostname="localhost")
except TimeoutError:
    print("handled as a timeout")
except ValueError:
    print("rejected as ValueError")

sock = connect()
try:
    wrong.wrap_socket(sock, server_hostname="localhost")
except OSError:
    print("rejected as OSError")

unverified = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
unverified.check_hostname = False
unverified.verify_mode = ssl.CERT_NONE
tls = unverified.wrap_socket(connect(), server_hostname="localhost")
print("unverified connection:", tls.version() is not None)
tls.close()

wrong.wrap_socket(connect(), server_hostname="localhost")
print("not reached")
