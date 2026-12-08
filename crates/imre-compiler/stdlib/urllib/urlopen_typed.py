"""urllib.request.urlopen and urllib.error's exceptions for native compilation.

urlopen opens plain-HTTP URLs with the checked http.client connection, follows
redirects as HTTPRedirectHandler does and raises HTTPError for an error
status. Other schemes raise URLError; there is no opener, proxy or handler
chain.
"""

from http.client import HTTPConnection, HTTPMessage, HTTPResponse
from urllib.parse import urljoin, urlsplit

_REDIRECTS = (301, 302, 303, 307, 308)
_MAX_REDIRECTIONS = 10


class URLError(OSError):
    reason: str

    def __init__(self, reason: str) -> None:
        super().__init__(reason)
        self.reason = reason

    def __str__(self) -> str:
        return "<urlopen error " + self.reason + ">"


class HTTPError(URLError):
    code: int
    msg: str
    url: str
    hdrs: HTTPMessage

    def __init__(self, url: str, code: int, msg: str, hdrs: HTTPMessage) -> None:
        super().__init__(msg)
        self.url = url
        self.code = code
        self.msg = msg
        self.hdrs = hdrs

    def getcode(self) -> int:
        return self.code

    def geturl(self) -> str:
        return self.url

    def __str__(self) -> str:
        return "HTTP Error " + str(self.code) + ": " + self.msg


class ContentTooShortError(URLError):
    pass


def urlopen(url: str, data: bytes | None = None, timeout=None) -> HTTPResponse:
    method = "GET" if data is None else "POST"
    body = data
    for _ in range(_MAX_REDIRECTIONS + 1):
        parts = urlsplit(url)
        if parts.scheme != "http":
            raise URLError("unknown url type: " + parts.scheme)
        host = parts.netloc.split("@")[-1]
        if not host:
            raise URLError("no host given")
        target = parts.path or "/"
        if parts.query:
            target = target + "?" + parts.query
        connection = HTTPConnection(host, None, timeout)
        headers = {"Connection": "close", "User-Agent": "Python-urllib/3.14"}
        if body is not None:
            headers["Content-Type"] = "application/x-www-form-urlencoded"
        connection.request(method, target, body, headers)
        response = connection.getresponse()
        response.url = url
        location = response.getheader("location")
        if response.status in _REDIRECTS and location is not None:
            response.close()
            url = urljoin(url, location)
            if response.status in (301, 302, 303) and method == "POST":
                method = "GET"
                body = None
            continue
        if not 200 <= response.status < 300:
            response.close()
            raise HTTPError(url, response.status, response.reason, response.headers)
        return response
    raise HTTPError(
        url,
        310,
        "The HTTP server returned a redirect error that would lead to an infinite loop.",
        HTTPMessage(),
    )
