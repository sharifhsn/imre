"""HTTP/1.1 client connections for native compilation.

http.client's HTTPResponse derives from io.BufferedIOBase, and its headers
come from the email package; both need the object runtime. This checked
module keeps the public connection and response protocol that programs use
(request, getresponse, read, status, reason, headers) over the native
socket. It speaks plain HTTP only: HTTPSConnection needs ssl, which native
builds do not provide.
"""

import socket

HTTP_PORT = 80
HTTPS_PORT = 443

_MAXLINE = 65536
_MAXHEADERS = 100


def _latin1(data: bytes) -> str:
    return "".join([chr(byte) for byte in data])


def _newline(data: bytes) -> int:
    for index in range(len(data)):
        if data[index] == 10:
            return index
    return -1


def _last(text: str, separator: str) -> int:
    found = -1
    at = text.find(separator)
    while at >= 0:
        found = at
        at = text.find(separator, at + 1)
    return found


class HTTPException(Exception):
    pass


class NotConnected(HTTPException):
    pass


class InvalidURL(HTTPException):
    pass


class ImproperConnectionState(HTTPException):
    pass


class CannotSendRequest(ImproperConnectionState):
    pass


class ResponseNotReady(ImproperConnectionState):
    pass


class BadStatusLine(HTTPException):
    pass


class RemoteDisconnected(BadStatusLine):
    pass


class LineTooLong(HTTPException):
    pass


class IncompleteRead(HTTPException):
    pass


class HTTPMessage:
    """Response headers in arrival order; lookups ignore case."""

    _items: list[tuple[str, str]]

    def __init__(self) -> None:
        self._items = []

    def add(self, name: str, value: str) -> None:
        self._items.append((name, value))

    def get(self, name: str, failobj: str | None = None) -> str | None:
        key = name.lower()
        for item_name, value in self._items:
            if item_name.lower() == key:
                return value
        return failobj

    def get_all(self, name: str) -> list[str]:
        key = name.lower()
        return [value for item_name, value in self._items if item_name.lower() == key]

    def items(self) -> list[tuple[str, str]]:
        return list(self._items)

    def keys(self) -> list[str]:
        return [name for name, _ in self._items]

    def __str__(self) -> str:
        return "".join(name + ": " + value + "\n" for name, value in self._items) + "\n"


class _Reader:
    """Buffered reads from a connected socket."""

    _sock: socket.socket
    _buffer: bytes

    def __init__(self, sock: socket.socket) -> None:
        self._sock = sock
        self._buffer = b""

    def _fill(self) -> bool:
        chunk = self._sock.recv(_MAXLINE)
        if not chunk:
            return False
        self._buffer = self._buffer + chunk
        return True

    def readline(self) -> bytes:
        end = _newline(self._buffer)
        while end < 0:
            if len(self._buffer) > _MAXLINE:
                raise LineTooLong("header line")
            if not self._fill():
                line = self._buffer
                self._buffer = b""
                return line
            end = _newline(self._buffer)
        line = self._buffer[: end + 1]
        self._buffer = self._buffer[end + 1 :]
        return line

    def read(self, amount: int) -> bytes:
        while len(self._buffer) < amount:
            if not self._fill():
                break
        data = self._buffer[:amount]
        self._buffer = self._buffer[amount:]
        return data

    def read_all(self) -> bytes:
        while self._fill():
            pass
        data = self._buffer
        self._buffer = b""
        return data


class HTTPResponse:
    status: int
    reason: str
    version: int
    headers: HTTPMessage
    msg: HTTPMessage
    url: str | None
    length: int | None
    chunked: bool
    closed: bool
    _method: str
    _reader: _Reader
    _sock: socket.socket
    _chunk_left: int
    _done: bool

    def __init__(self, sock: socket.socket, method: str = "GET", url: str | None = None) -> None:
        self._sock = sock
        self._reader = _Reader(sock)
        self._method = method
        self.url = url
        self.status = 0
        self.reason = ""
        self.version = 11
        self.headers = HTTPMessage()
        self.msg = self.headers
        self.length = None
        self.chunked = False
        self.closed = False
        self._chunk_left = 0
        self._done = False

    def begin(self) -> None:
        line = self._reader.readline()
        if not line:
            raise RemoteDisconnected("Remote end closed connection without response")
        text = _latin1(line).rstrip("\r\n")
        parts = text.split(" ", 2)
        if len(parts) < 2 or not parts[0].startswith("HTTP/"):
            raise BadStatusLine(text)
        self.version = 10 if parts[0] == "HTTP/1.0" else 11
        if not parts[1].isdigit() or len(parts[1]) != 3:
            raise BadStatusLine(text)
        self.status = int(parts[1])
        self.reason = parts[2] if len(parts) > 2 else ""
        count = 0
        while True:
            header = _latin1(self._reader.readline())
            if header in ("\r\n", "\n", ""):
                break
            count += 1
            if count > _MAXHEADERS:
                raise HTTPException("got more than 100 headers")
            name, _, value = header.partition(":")
            self.headers.add(name.strip(), value.strip())
        encoding = self.headers.get("transfer-encoding")
        self.chunked = encoding is not None and encoding.lower() == "chunked"
        declared = self.headers.get("content-length")
        if not self.chunked and declared is not None and declared.strip().isdigit():
            self.length = int(declared.strip())
        if self.status in (204, 304) or 100 <= self.status < 200 or self._method == "HEAD":
            self.length = 0

    def _read_chunked(self, amount: int) -> bytes:
        data = b""
        while not self._done and (amount < 0 or len(data) < amount):
            if self._chunk_left == 0:
                size_line = _latin1(self._reader.readline())
                size_text = size_line.split(";", 1)[0].strip()
                if not size_text:
                    raise IncompleteRead("chunk size")
                self._chunk_left = int(size_text, 16)
                if self._chunk_left == 0:
                    while self._reader.readline() not in (b"\r\n", b"\n", b""):
                        pass
                    self._done = True
                    break
            want = self._chunk_left if amount < 0 else min(self._chunk_left, amount - len(data))
            piece = self._reader.read(want)
            if not piece:
                raise IncompleteRead("chunk")
            data += piece
            self._chunk_left -= len(piece)
            if self._chunk_left == 0:
                self._reader.readline()
        return data

    def read(self, amt: int = -1) -> bytes:
        if self.closed:
            return b""
        if self.chunked:
            data = self._read_chunked(amt)
        else:
            length = self.length
            if length is None:
                data = self._reader.read_all() if amt < 0 else self._reader.read(amt)
            else:
                want = length if amt < 0 else min(amt, length)
                data = self._reader.read(want)
                if len(data) < want:
                    raise IncompleteRead("expected " + str(want) + " bytes, got " + str(len(data)))
                self.length = length - len(data)
        if amt < 0 or not data:
            self.close()
        return data

    def readline(self) -> bytes:
        return self._reader.readline()

    def getheader(self, name: str, default: str | None = None) -> str | None:
        return self.headers.get(name, default)

    def getheaders(self) -> list[tuple[str, str]]:
        return self.headers.items()

    def getcode(self) -> int:
        return self.status

    def geturl(self) -> str | None:
        return self.url

    def info(self) -> HTTPMessage:
        return self.headers

    def isclosed(self) -> bool:
        return self.closed

    def readable(self) -> bool:
        return True

    def close(self) -> None:
        if not self.closed:
            self.closed = True
            self._sock.close()

    def __enter__(self) -> "HTTPResponse":
        return self

    def __exit__(self, *args: object) -> None:
        self.close()


def _seconds(timeout) -> float | None:
    """A timeout of None, int or float seconds (inferred per program) as float."""
    if timeout is None:
        return None
    # str() then float() type-checks for each inferred type and is exact.
    return float(str(timeout))


def _host_port(host: str, port: int | None) -> tuple[str, int]:
    if port is None:
        colon = _last(host, ":")
        if colon > _last(host, "]") and colon >= 0:
            text = host[colon + 1 :]
            if text and not text.isdigit():
                raise InvalidURL("nonnumeric port: '" + text + "'")
            port = int(text) if text else HTTP_PORT
            host = host[:colon]
        else:
            port = HTTP_PORT
    if host.startswith("[") and host.endswith("]"):
        host = host[1:-1]
    return host, port


class HTTPConnection:
    host: str
    port: int
    timeout: float | None
    sock: socket.socket | None
    debuglevel: int
    _request: bytes
    _method: str

    default_port = HTTP_PORT

    def __init__(self, host: str, port: int | None = None, timeout=None) -> None:
        address = _host_port(host, port)
        self.host = address[0]
        self.port = address[1]
        self.timeout = _seconds(timeout)
        self.sock = None
        self.debuglevel = 0
        self._request = b""
        self._method = ""

    def set_debuglevel(self, level: int) -> None:
        self.debuglevel = level

    def connect(self) -> None:
        timeout = self.timeout
        if timeout is None:
            self.sock = socket.create_connection((self.host, self.port))
        else:
            self.sock = socket.create_connection((self.host, self.port), timeout)

    def close(self) -> None:
        sock = self.sock
        self.sock = None
        if sock is not None:
            sock.close()

    def putrequest(self, method: str, url: str, skip_host: bool = False,
                   skip_accept_encoding: bool = False) -> None:
        if self._request:
            raise CannotSendRequest("Request-sent")
        self._method = method
        line = method + " " + (url or "/") + " HTTP/1.1\r\n"
        self._request = line.encode("ascii")
        if not skip_host:
            host = self.host if ":" not in self.host else "[" + self.host + "]"
            if self.port != self.default_port:
                host = host + ":" + str(self.port)
            self.putheader("Host", host)
        if not skip_accept_encoding:
            self.putheader("Accept-Encoding", "identity")

    def putheader(self, header: str, value: str) -> None:
        if not self._request:
            raise CannotSendRequest("putheader before putrequest")
        self._request = self._request + (header + ": " + value + "\r\n").encode("latin-1")

    def endheaders(self, message_body: bytes | None = None) -> None:
        data = self._request + b"\r\n"
        self._request = b""
        if message_body is not None:
            data += message_body
        self.send(data)

    def send(self, data: bytes) -> None:
        if self.sock is None:
            self.connect()
        sock = self.sock
        assert sock is not None
        sock.sendall(data)

    def request(self, method: str, url: str, body: bytes | str | None = None,
                headers: dict[str, str] | None = None) -> None:
        names: list[str] = []
        if headers is not None:
            names = [name.lower() for name in headers]
        self.putrequest(method, url, "host" in names, "accept-encoding" in names)
        payload: bytes | None = None
        if isinstance(body, str):
            payload = body.encode("iso-8859-1")
        elif isinstance(body, bytes):
            payload = body
        if payload is not None and "content-length" not in names:
            self.putheader("Content-Length", str(len(payload)))
        elif payload is None and method in ("POST", "PUT", "PATCH") and "content-length" not in names:
            self.putheader("Content-Length", "0")
        if headers is not None:
            for name in headers:
                self.putheader(name, headers[name])
        self.endheaders(payload)

    def getresponse(self) -> HTTPResponse:
        sock = self.sock
        if sock is None or not self._method:
            raise ResponseNotReady("Idle")
        response = HTTPResponse(sock, self._method)
        self._method = ""
        # The response owns the socket; the next request opens a new connection.
        self.sock = None
        response.begin()
        return response


responses: dict[int, str] = {
    100: "Continue", 101: "Switching Protocols", 200: "OK", 201: "Created",
    202: "Accepted", 204: "No Content", 206: "Partial Content",
    301: "Moved Permanently", 302: "Found", 303: "See Other", 304: "Not Modified",
    307: "Temporary Redirect", 308: "Permanent Redirect", 400: "Bad Request",
    401: "Unauthorized", 403: "Forbidden", 404: "Not Found", 405: "Method Not Allowed",
    408: "Request Timeout", 409: "Conflict", 410: "Gone", 413: "Content Too Large",
    429: "Too Many Requests", 500: "Internal Server Error", 501: "Not Implemented",
    502: "Bad Gateway", 503: "Service Unavailable", 504: "Gateway Timeout",
}
