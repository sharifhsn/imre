import socket
import ssl

HOST = "example.com"

print(ssl.CERT_NONE, ssl.CERT_OPTIONAL, ssl.CERT_REQUIRED)
print(ssl.PROTOCOL_TLS_CLIENT, ssl.HAS_SNI, ssl.HAS_ALPN)
print(ssl.OP_NO_COMPRESSION, ssl.OP_NO_TICKET, ssl.OP_NO_SSLv3)

context = ssl.create_default_context()
print(context.verify_mode == ssl.CERT_REQUIRED, context.check_hostname)
print(context.options & ssl.OP_NO_COMPRESSION != 0)
context.options |= ssl.OP_NO_TICKET
print(context.options & ssl.OP_NO_TICKET != 0)
context.set_alpn_protocols(["http/1.1"])

sock = socket.create_connection((HOST, 443), 20)
tls = context.wrap_socket(sock, server_hostname=HOST)
version = tls.version()
print(version is not None and version in ("TLSv1.2", "TLSv1.3"))
print(tls.selected_alpn_protocol())
tls.sendall(b"GET / HTTP/1.1\r\nHost: example.com\r\nConnection: close\r\n\r\n")
reader = tls.makefile("rb")
status = reader.readline()
print(status[:12])
headers = 0
while True:
    line = reader.readline()
    if line == b"\r\n" or line == b"":
        break
    headers += 1
print(headers > 0)
body = reader.read()
print(b"Example Domain" in body)
reader.close()
tls.close()

manual = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
manual.load_default_certs()
print(manual.verify_mode, manual.check_hostname)
sock = socket.create_connection((HOST, 443), 20)
tls = manual.wrap_socket(sock, server_hostname=HOST)
tls.sendall(b"HEAD / HTTP/1.1\r\nHost: example.com\r\nConnection: close\r\n\r\n")
data = b""
while True:
    chunk = tls.recv(4096)
    if not chunk:
        break
    data += chunk
print(data[:12])
tls.close()

strict = ssl.create_default_context()
sock = socket.create_connection((HOST, 443), 20)
try:
    strict.wrap_socket(sock, server_hostname="wrong.host.invalid")
    print("accepted")
except ssl.SSLError:
    print("rejected")
sock.close()

loose = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
loose.check_hostname = False
loose.verify_mode = ssl.CERT_NONE
print(loose.verify_mode, loose.check_hostname)
sock = socket.create_connection((HOST, 443), 20)
tls = loose.wrap_socket(sock, server_hostname=HOST)
version = tls.version()
print(version is not None and version in ("TLSv1.2", "TLSv1.3"))
tls.close()
