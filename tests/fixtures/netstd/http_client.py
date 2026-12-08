"""http.client: requests on the wire, response reading, header parsing and failures."""
import http.client
import sys

port = int(sys.argv[1])


def show_headers(response: http.client.HTTPResponse) -> None:
    for name, value in response.getheaders():
        print(" ", name + ":", value)


def get(conn: http.client.HTTPConnection, path: str) -> None:
    conn.request("GET", path)
    response = conn.getresponse()
    print(path, response.status, response.reason, response.version, response.chunked, response.will_close)
    show_headers(response)
    body = response.read()
    print(" ", len(body), body[:60], response.isclosed(), response.closed)


conn = http.client.HTTPConnection("127.0.0.1", port, timeout=10.0)
print(conn.host, conn.port == port, conn.sock is None)
for path in ("/hello", "/chunked", "/nocontent", "/continue", "/reasonless", "/notfound", "/headers", "/big"):
    get(conn, path)
print(conn.sock is None)
get(conn, "/close")
print(conn.sock is None)
get(conn, "/http10")
get(conn, "/http10-keepalive")
conn.close()

def text(value: str | None) -> str:
    return "None" if value is None else repr(value)


def echoed(conn: http.client.HTTPConnection) -> str:
    """The request as the peer received it, without the port that changes per run."""
    return str(conn.getresponse().read(), "iso-8859-1").replace(str(port), "PORT")


def fresh() -> http.client.HTTPConnection:
    return http.client.HTTPConnection("127.0.0.1", port, timeout=10.0)


# Request forms: the bytes on the wire as the peer saw them.
conn = fresh()
conn.request("POST", "/echo", body=b"payload", headers={"X-One": "1", "Accept-Encoding": "gzip"})
print(echoed(conn))
conn.request("POST", "/echo", "caf\xe9")
print(echoed(conn).encode("latin-1"))
conn.request("PUT", "/echo")
print(echoed(conn))
conn.request("GET", "/echo", headers={"Host": "elsewhere:81", "content-length": "0"})
print(echoed(conn))
conn.request("POST", "/echo", b"chunk me", {"Transfer-Encoding": "chunked"}, encode_chunked=True)
print(echoed(conn))
conn.putrequest("GET", "/echo", skip_host=True, skip_accept_encoding=True)
conn.putheader("X-Multi", "a", "b")
conn.putheader("Host", "manual")
conn.endheaders()
print(echoed(conn))
conn.putrequest("POST", "/echo")
conn.putheader("Content-Length", "4")
conn.endheaders(b"body")
print(echoed(conn))
conn.close()

# Response reading.
conn = fresh()
conn.request("GET", "/hello")
response = conn.getresponse()
print(response.read(5), response.read(0), response.read(100), response.read(5), response.isclosed())
conn.request("GET", "/lines")
response = conn.getresponse()
print(response.readline(), response.readline(3), response.read1(4), response.peek()[:2], response.readline(), response.readline(), response.readline())
conn.request("GET", "/lines")
for line in conn.getresponse():
    print(line)
conn.request("GET", "/chunked")
response = conn.getresponse()
print(response.read(3), response.read1(1), response.read1(), response.peek(), response.read(100), response.read(), response.isclosed())
conn.request("GET", "/chunked-lines")
response = conn.getresponse()
print(response.readline(), response.readline(2), response.readline(), response.read1(2), response.readline(), response.readline())
conn.request("GET", "/chunked-lines")
print([line for line in conn.getresponse()])
conn.request("HEAD", "/hello")
response = conn.getresponse()
print(response.status, text(response.getheader("content-length")), response.length == 0, response.read(), response.isclosed())
conn.request("GET", "/hello")
response = conn.getresponse()
print(response.closed, response.fileno() > 2, response.readable(), response.writable(), response.seekable())
print(text(response.getheader("x-peer")), text(response.getheader("absent")), text(response.getheader("absent", "fallback")))
print(response.getcode(), response.code, response.length == 16, response.chunked)
response.close()
print(response.closed, response.isclosed())
try:
    response.flush()
except ValueError as error:
    print("ValueError", error)
try:
    response.fileno()
except AttributeError as error:
    print("AttributeError", error)
print(response.read(), response.readline(), response.read1(), response.peek())
conn.close()

conn = fresh()
conn.request("GET", "/hello")
with conn.getresponse() as managed:
    print(managed.read(5), managed.closed)
print(managed.closed, managed.isclosed())
conn.close()

# Header parsing.
conn = fresh()
conn.request("GET", "/headers")
response = conn.getresponse()
message = response.msg
assert message is not None
print(message.items())
print(message.keys(), message.values())
cookies = message.get_all("set-cookie")
assert cookies is not None
print(cookies, text(message.get("X-FOLDED")), text(message["x-latin"]), text(message["none"]))
print(text(response.getheader("Set-Cookie")), len(message.defects), message.is_multipart(), repr(message.get_payload()))
print(message.get_content_type(), message.getallmatchingheaders("set-cookie"))
response.read()
for path in ("/multipart", "/multipart-noboundary", "/defect"):
    conn.request("GET", path)
    response = conn.getresponse()
    message = response.msg
    assert message is not None
    print(path, [repr(defect) for defect in message.defects], repr(message.get_payload()), message.is_multipart(), message.keys())
    response.read()
conn.close()

# Connection state and failures.
conn = fresh()
try:
    conn.getresponse()
except http.client.ResponseNotReady as error:
    print("ResponseNotReady", error)
try:
    conn.putheader("A", "b")
except http.client.CannotSendHeader as error:
    print("CannotSendHeader", repr(error))
try:
    conn.endheaders()
except http.client.CannotSendHeader as error:
    print("CannotSendHeader", repr(error))
conn.putrequest("GET", "/hello")
try:
    conn.putrequest("GET", "/hello")
except http.client.CannotSendRequest as error:
    print("CannotSendRequest", error)
for name, value in (("bad name", "v"), ("ok", "line\nbreak"), (":colon", "v"), ("", "v"), ("ok", "fold\r\n continues")):
    try:
        conn.putheader(name, value)
        print("accepted", name)
    except ValueError as error:
        print("ValueError", error)
conn.endheaders()
first = conn.getresponse()
conn.request("GET", "/hello")
try:
    conn.getresponse()
except http.client.ResponseNotReady as error:
    print("ResponseNotReady", error)
print(first.read())
print(conn.getresponse().read())
conn.close()
for method, url in (("GE\tT", "/"), ("GET", "/a b"), ("GET", "/a\r\nX: y"), ("GET", "/€")):
    conn = fresh()
    try:
        conn.request(method, url)
        print("sent")
    except http.client.InvalidURL as error:
        print("InvalidURL", error)
    except UnicodeEncodeError:
        print("UnicodeEncodeError")
    except ValueError as error:
        print("ValueError", error)
    conn.close()
for path in ("/bad", "/badcode", "/http2", "/drop", "/short", "/short-chunk", "/bad-chunk"):
    conn = fresh()
    conn.request("GET", path)
    try:
        response = conn.getresponse()
        print(path, response.status, response.read())
    except http.client.RemoteDisconnected as error:
        print(path, "RemoteDisconnected", error, error.line)
    except http.client.BadStatusLine as error:
        print(path, "BadStatusLine", repr(error), error.line)
    except http.client.UnknownProtocol as error:
        print(path, "UnknownProtocol", repr(error), error.version)
    except http.client.IncompleteRead as error:
        print(path, "IncompleteRead", error, repr(error), error.partial, error.expected is None)
    except http.client.HTTPException as error:
        print(path, "HTTPException", repr(error))
    print(conn.sock is None)
    conn.close()
try:
    fresh().request("GET", "/drop")
    raise http.client.RemoteDisconnected("gone")
except ConnectionResetError as error:
    print("ConnectionResetError", error)
for host in ("example.org:8080", "[::1]:99", "[::1]", "example.org:", "example.org:http", "bad host"):
    try:
        probe = http.client.HTTPConnection(host)
        print(probe.host, probe.port, probe.source_address is None, probe.blocksize)
    except http.client.InvalidURL as error:
        print("InvalidURL", error)
probe = http.client.HTTPConnection("example.org")
probe.set_debuglevel(0)
probe.set_tunnel("target.example", 8443, {"Proxy-Authorization": "basic x"})
print(text(probe._tunnel_host), probe._tunnel_port == 8443)
print(probe._tunnel_headers)
print(probe.debuglevel, probe.auto_open)
print(http.client.HTTPConnection.default_port)
print(http.client.HTTP_PORT, http.client.HTTPS_PORT, http.client.responses[404], http.client.NOT_FOUND == 404, http.client._MAXLINE)
