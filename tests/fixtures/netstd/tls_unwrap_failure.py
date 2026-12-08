"""A failed SSLSocket.unwrap() leaves the TLS session in place.

Arguments: <port> <cafile>. The peer never answers close_notify, so unwrap()
times out; what is sent afterwards must not reach the peer in cleartext.
"""
import socket
import ssl
import sys

port = int(sys.argv[1])
context = ssl.create_default_context()
context.load_verify_locations(sys.argv[2])
sock = socket.create_connection(("127.0.0.1", port), 5)
tls = context.wrap_socket(sock, server_hostname="localhost")
tls.sendall(b"hello\r\n")
tls.settimeout(0.5)
try:
    tls.unwrap()
    print("unwrap succeeded")
except TimeoutError:
    print("unwrap failed: TimeoutError")
except OSError:
    print("unwrap failed: OSError")
try:
    tls.sendall(b"Authorization: Bearer SECRET\r\n")
    print("sent after failed unwrap")
except ssl.SSLError:
    print("send refused after failed unwrap: SSLError")
except OSError:
    print("send refused after failed unwrap: OSError")
tls.close()
