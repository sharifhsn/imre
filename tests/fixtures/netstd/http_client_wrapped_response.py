"""http.client responses read the way urllib3's response wrapper reads them."""
import sys
from http.client import HTTPConnection, HTTPResponse, HTTPMessage, _MAXLINE
from email.errors import MultipartInvariantViolationDefect, StartBoundaryNotFoundDefect, MessageDefect

port = int(sys.argv[1])


def assert_header_parsing(headers: HTTPMessage) -> None:
    unparsed_data = None
    if not headers.is_multipart():
        payload = headers.get_payload()
        if isinstance(payload, (bytes, str)):
            unparsed_data = payload
    defects = [
        defect
        for defect in headers.defects
        if not isinstance(defect, (StartBoundaryNotFoundDefect, MultipartInvariantViolationDefect))
    ]
    if defects or unparsed_data:
        raise ValueError("header parsing error")


def chunk_length(response: HTTPResponse) -> int:
    fp = response.fp
    assert fp is not None
    line = fp.readline(_MAXLINE + 1)
    return int(line.decode().strip(), 16)


conn = HTTPConnection("127.0.0.1", port, timeout=5.0)
conn.request("GET", "/chunked")
r = conn.getresponse()
message = r.msg
assert message is not None
assert_header_parsing(message)
print(isinstance(message, HTTPMessage), r.fp is None, r.isclosed(), r.closed, r.fileno() > 2)
n = chunk_length(r)
print(n, r._safe_read(n), r._safe_read(2))
r.flush()
r.close()
conn.close()
conn.request("GET", "/hello")
r = conn.getresponse()
print(r.read1(3), r.read(2), r._method == "GET", r.version, r.reason)
message = r.msg
assert message is not None
message["X-New"] = "v"
both = message.get_all("x-peer")
assert both is not None
print(both)
print(message.items())
conn.close()
