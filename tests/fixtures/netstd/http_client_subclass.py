"""A connection class built on http.client.HTTPConnection the way urllib3's is."""
import socket
import sys

import http.client
from http.client import HTTPConnection as _HTTPConnection
from http.client import HTTPException as HTTPException
from http.client import ResponseNotReady

port = int(sys.argv[1])
SKIP_HEADER = "@@@SKIP_HEADER@@@"


class ResponseOptions:
    def __init__(self, request_method: str, request_url: str, preload_content: bool) -> None:
        self.request_method = request_method
        self.request_url = request_url
        self.preload_content = preload_content


class Response:
    """What urllib3 builds around the http.client response."""

    def __init__(self, body: http.client.HTTPResponse, headers: list[tuple[str, str]], status: int,
                 version: int, version_string: str, reason: str, request_method: str,
                 request_url: str) -> None:
        self._fp = body
        self.headers = headers
        self.status = status
        self.version = version
        self.version_string = version_string
        self.reason = reason
        self.request_method = request_method
        self.request_url = request_url

    def read(self) -> bytes:
        return self._fp.read()


class NewConnectionError(Exception):
    pass


class Connection(_HTTPConnection):
    default_port = 80

    is_verified: bool
    proxy_is_verified: bool | None
    _has_connected_to_proxy: bool
    _response_options: ResponseOptions | None
    _tunnel_scheme: str | None

    def __init__(self, host: str, port: int | None = None, *, timeout: float | None = 5.0,
                 source_address: tuple[str, int] | None = None, blocksize: int = 16384) -> None:
        super().__init__(host=host, port=port, timeout=timeout, source_address=source_address,
                         blocksize=blocksize)
        self.is_verified = False
        self.proxy_is_verified = None
        self._has_connected_to_proxy = False
        self._response_options = None
        self._tunnel_scheme = None

    def _new_conn(self) -> socket.socket:
        try:
            sock = socket.create_connection((self.host, self.port), self.timeout)
        except socket.gaierror as e:
            raise NewConnectionError("name resolution failed") from e
        except OSError as e:
            raise NewConnectionError(f"Failed to establish a new connection: {e}") from e
        sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        return sock

    def set_tunnel(self, host: str, port: int | None = None, headers: dict[str, str] | None = None,
                   scheme: str = "http") -> None:
        if scheme not in ("http", "https"):
            raise ValueError(f"Invalid proxy scheme for tunneling: {scheme!r}, must be either 'http' or 'https'")
        super().set_tunnel(host, port=port, headers=headers)
        self._tunnel_scheme = scheme

    def connect(self) -> None:
        self.sock = self._new_conn()
        if self._tunnel_host:
            self._has_connected_to_proxy = True
            self._tunnel()
        self._has_connected_to_proxy = False

    @property
    def is_closed(self) -> bool:
        return self.sock is None

    def close(self) -> None:
        try:
            super().close()
        finally:
            self.sock = None
            self.is_verified = False
            self.proxy_is_verified = None
            self._has_connected_to_proxy = False
            self._response_options = None
            self._tunnel_host = None
            self._tunnel_port = None
            self._tunnel_scheme = None

    def putrequest(self, method: str, url: str, skip_host: bool = False,
                   skip_accept_encoding: bool = False) -> None:
        for char in method:
            if not (char.isalnum() or char in "-!#$%&'*+.^_`|~"):
                raise ValueError(f"Method cannot contain non-token characters {method!r} (found at least {char!r})")
        return super().putrequest(method, url, skip_host=skip_host,
                                  skip_accept_encoding=skip_accept_encoding)

    def putheader(self, header: str, *values: str) -> None:
        if not any(isinstance(v, str) and v == SKIP_HEADER for v in values):
            super().putheader(header, *values)
        elif header.lower() not in ("accept-encoding", "host", "user-agent"):
            raise ValueError("SKIP_HEADER only supports 'Accept-Encoding', 'Host', 'User-Agent'")

    def request(  # type: ignore[override]  # ty: ignore[invalid-method-override]
        self, method: str, url: str, body: bytes | str | None = None,
        headers: dict[str, str] | None = None, *, chunked: bool = False,
        preload_content: bool = True,
    ) -> None:
        sock = self.sock
        if sock is not None:
            sock.settimeout(self.timeout)
        self._response_options = ResponseOptions(method, url, preload_content)
        if headers is None:
            headers = {}
        header_keys = {k.lower() for k in headers}
        skip_accept_encoding = "accept-encoding" in header_keys
        skip_host = "host" in header_keys
        self.putrequest(method, url, skip_accept_encoding=skip_accept_encoding, skip_host=skip_host)
        chunks: list[bytes] = []
        if isinstance(body, str):
            chunks.append(body.encode("utf-8"))
        elif body is not None:
            chunks.append(body)
        if chunked:
            if "transfer-encoding" not in header_keys:
                self.putheader("Transfer-Encoding", "chunked")
        elif "content-length" not in header_keys and chunks:
            self.putheader("Content-Length", str(len(chunks[0])))
        if "user-agent" not in header_keys:
            self.putheader("User-Agent", "fixture/1.0")
        for header, value in headers.items():
            self.putheader(header, value)
        self.endheaders()
        for chunk in chunks:
            if not chunk:
                continue
            if chunked:
                self.send(("%x\r\n" % len(chunk)).encode("ascii") + chunk + b"\r\n")
            else:
                self.send(chunk)
        if chunked:
            self.send(b"0\r\n\r\n")

    def getresponse(  # type: ignore[override]  # ty: ignore[invalid-method-override]
        self,
    ) -> Response:
        resp_options = self._response_options
        if resp_options is None:
            raise ResponseNotReady()
        self._response_options = None
        sock = self.sock
        assert sock is not None
        sock.settimeout(self.timeout)
        httplib_response = super().getresponse()
        message = httplib_response.msg
        assert message is not None
        return Response(
            body=httplib_response,
            headers=message.items(),
            status=httplib_response.status,
            version=httplib_response.version,
            version_string=self._http_vsn_str,
            reason=httplib_response.reason,
            request_method=resp_options.request_method,
            request_url=resp_options.request_url,
        )


def show(response: Response) -> None:
    print(response.status, response.reason, response.version, response.version_string,
          response.request_method, response.request_url)
    print(response.headers)
    print(str(response.read(), "iso-8859-1").replace(str(port), "PORT"))


conn = Connection("127.0.0.1", port)
print(conn.host, conn.port == port, conn.is_closed, conn.blocksize, conn.default_port)
conn.request("GET", "/hello")
print(conn.is_closed)
show(conn.getresponse())
conn.request("POST", "/echo", body="caf\xe9", headers={"Accept-Encoding": SKIP_HEADER, "X-Custom": "1"})
show(conn.getresponse())
conn.request("POST", "/echo", body=b"chunked body", chunked=True, headers={"User-Agent": SKIP_HEADER})
show(conn.getresponse())
conn.request("GET", "/chunked")
show(conn.getresponse())
try:
    conn.getresponse()
except ResponseNotReady:
    print("ResponseNotReady")
try:
    conn.request("GE T", "/hello")
except ValueError as error:
    print("ValueError", error)
conn.close()
print(conn.is_closed, conn.is_verified)
try:
    conn.request("GET", "/hello", headers={"X-Custom": SKIP_HEADER})
except ValueError as error:
    print("ValueError", error)
conn.close()
# The aborted request is still buffered, so the peer sees its request line first.
conn.request("GET", "/drop")
show(conn.getresponse())
conn.request("GET", "/drop")
try:
    conn.getresponse()
except HTTPException as error:
    print("HTTPException", repr(error))
except OSError as error:
    print("OSError", error)
conn.close()
conn.set_tunnel("target.example", 8443, scheme="https")
print(conn._tunnel_scheme == "https", conn._tunnel_host == "target.example")
conn.close()
print(conn._tunnel_host is None)
