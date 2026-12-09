"""http.client.HTTPSConnection: requests over TLS, verification failures and reuse."""
import http.client
import ssl
import sys

port = int(sys.argv[1])
cafile = sys.argv[2]
other_cafile = sys.argv[3]


def get(conn: http.client.HTTPSConnection, path: str) -> None:
    conn.request("GET", path)
    response = conn.getresponse()
    body = response.read()
    print(path, response.status, response.reason, response.version, len(body), body[:40], response.isclosed())


trusted = ssl.create_default_context()
trusted.load_verify_locations(cafile)
untrusted = ssl.create_default_context()
untrusted.load_verify_locations(other_cafile)
conn = http.client.HTTPSConnection("localhost", port, timeout=10.0, context=trusted)
print(conn.host, conn.port == port, conn.sock is None, http.client.HTTPSConnection.default_port)
for path in ("/hello", "/chunked", "/big", "/nocontent", "/notfound"):
    get(conn, path)
sock = conn.sock
assert sock is not None
version = sock.version()
print(version is not None and version in ("TLSv1.2", "TLSv1.3"))
conn.request("POST", "/echo", body=b"over tls", headers={"X-One": "1"})
print(str(conn.getresponse().read(), "iso-8859-1").replace(str(port), "PORT"))
get(conn, "/close")
print(conn.sock is None)
get(conn, "/hello")
conn.close()
print(conn.sock is None)

# A certificate the context does not trust, and a name the certificate does not carry.
for label, context, host in (
    ("untrusted", untrusted, "localhost"),
    ("wrong name", trusted, "127.0.0.1"),
):
    conn = http.client.HTTPSConnection(host, port, timeout=10.0, context=context)
    try:
        conn.request("GET", "/hello")
        print(label, "connected")
    except ssl.SSLCertVerificationError as error:
        print(label, "SSLCertVerificationError", isinstance(error, ValueError))
    except ssl.SSLError:
        print(label, "SSLError")
    conn.close()

loose = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
loose.check_hostname = False
loose.verify_mode = ssl.CERT_NONE
conn = http.client.HTTPSConnection("127.0.0.1", port, timeout=10.0, context=loose)
get(conn, "/hello")
conn.close()
