"""HTTP/1.1 client side, with the classes and behaviour of CPython 3.14.5 Lib/http/client.py.

This is the fixed-layout form of that module: every attribute has one declared type, so
HTTPConnection, HTTPResponse and HTTPMessage are ordinary classes a program can subclass
and override. See licenses/CPython.txt. Where a declared type narrows what CPython
accepts, the difference is listed here:

* request bodies are bytes or str (no file objects or iterables), header names and
  values are str, send() takes bytes, and request() spells its empty default
  headers as None;
* an omitted timeout is stored as -1.0 where CPython stores socket._GLOBAL_DEFAULT_TIMEOUT;
  either way the socket keeps the default timeout of the socket module;
* HTTPResponse.version and status are 0 before begin() (CPython: the string 'UNKNOWN');
* IncompleteRead keeps its partial data in .partial only, not in .args;
* a str body that is not Latin-1 raises the codec's UnicodeEncodeError without the
  hint to encode it as UTF-8;
* a header block with Content-Type message/* is not parsed as a nested message.
"""

import email.errors
import email.message
import errno
import http
import io
import socket
import ssl
from collections.abc import Iterator
from urllib.parse import urlsplit

__all__ = ["HTTPResponse", "HTTPConnection",
           "HTTPException", "NotConnected", "UnknownProtocol",
           "UnknownTransferEncoding", "UnimplementedFileMode",
           "IncompleteRead", "InvalidURL", "ImproperConnectionState",
           "CannotSendRequest", "CannotSendHeader", "ResponseNotReady",
           "BadStatusLine", "LineTooLong", "RemoteDisconnected", "error",
           "responses", "HTTPSConnection"]

HTTP_PORT = 80
HTTPS_PORT = 443

_UNKNOWN = 'UNKNOWN'

# connection states
_CS_IDLE = 'Idle'
_CS_REQ_STARTED = 'Request-started'
_CS_REQ_SENT = 'Request-sent'

# The status codes are module constants, as in CPython.
CONTINUE = http.HTTPStatus.CONTINUE
SWITCHING_PROTOCOLS = http.HTTPStatus.SWITCHING_PROTOCOLS
PROCESSING = http.HTTPStatus.PROCESSING
EARLY_HINTS = http.HTTPStatus.EARLY_HINTS
OK = http.HTTPStatus.OK
CREATED = http.HTTPStatus.CREATED
ACCEPTED = http.HTTPStatus.ACCEPTED
NON_AUTHORITATIVE_INFORMATION = http.HTTPStatus.NON_AUTHORITATIVE_INFORMATION
NO_CONTENT = http.HTTPStatus.NO_CONTENT
RESET_CONTENT = http.HTTPStatus.RESET_CONTENT
PARTIAL_CONTENT = http.HTTPStatus.PARTIAL_CONTENT
MULTI_STATUS = http.HTTPStatus.MULTI_STATUS
ALREADY_REPORTED = http.HTTPStatus.ALREADY_REPORTED
IM_USED = http.HTTPStatus.IM_USED
MULTIPLE_CHOICES = http.HTTPStatus.MULTIPLE_CHOICES
MOVED_PERMANENTLY = http.HTTPStatus.MOVED_PERMANENTLY
FOUND = http.HTTPStatus.FOUND
SEE_OTHER = http.HTTPStatus.SEE_OTHER
NOT_MODIFIED = http.HTTPStatus.NOT_MODIFIED
USE_PROXY = http.HTTPStatus.USE_PROXY
TEMPORARY_REDIRECT = http.HTTPStatus.TEMPORARY_REDIRECT
PERMANENT_REDIRECT = http.HTTPStatus.PERMANENT_REDIRECT
BAD_REQUEST = http.HTTPStatus.BAD_REQUEST
UNAUTHORIZED = http.HTTPStatus.UNAUTHORIZED
PAYMENT_REQUIRED = http.HTTPStatus.PAYMENT_REQUIRED
FORBIDDEN = http.HTTPStatus.FORBIDDEN
NOT_FOUND = http.HTTPStatus.NOT_FOUND
METHOD_NOT_ALLOWED = http.HTTPStatus.METHOD_NOT_ALLOWED
NOT_ACCEPTABLE = http.HTTPStatus.NOT_ACCEPTABLE
PROXY_AUTHENTICATION_REQUIRED = http.HTTPStatus.PROXY_AUTHENTICATION_REQUIRED
REQUEST_TIMEOUT = http.HTTPStatus.REQUEST_TIMEOUT
CONFLICT = http.HTTPStatus.CONFLICT
GONE = http.HTTPStatus.GONE
LENGTH_REQUIRED = http.HTTPStatus.LENGTH_REQUIRED
PRECONDITION_FAILED = http.HTTPStatus.PRECONDITION_FAILED
CONTENT_TOO_LARGE = http.HTTPStatus.CONTENT_TOO_LARGE
REQUEST_ENTITY_TOO_LARGE = http.HTTPStatus.REQUEST_ENTITY_TOO_LARGE
URI_TOO_LONG = http.HTTPStatus.URI_TOO_LONG
REQUEST_URI_TOO_LONG = http.HTTPStatus.REQUEST_URI_TOO_LONG
UNSUPPORTED_MEDIA_TYPE = http.HTTPStatus.UNSUPPORTED_MEDIA_TYPE
RANGE_NOT_SATISFIABLE = http.HTTPStatus.RANGE_NOT_SATISFIABLE
REQUESTED_RANGE_NOT_SATISFIABLE = http.HTTPStatus.REQUESTED_RANGE_NOT_SATISFIABLE
EXPECTATION_FAILED = http.HTTPStatus.EXPECTATION_FAILED
IM_A_TEAPOT = http.HTTPStatus.IM_A_TEAPOT
MISDIRECTED_REQUEST = http.HTTPStatus.MISDIRECTED_REQUEST
UNPROCESSABLE_CONTENT = http.HTTPStatus.UNPROCESSABLE_CONTENT
UNPROCESSABLE_ENTITY = http.HTTPStatus.UNPROCESSABLE_ENTITY
LOCKED = http.HTTPStatus.LOCKED
FAILED_DEPENDENCY = http.HTTPStatus.FAILED_DEPENDENCY
TOO_EARLY = http.HTTPStatus.TOO_EARLY
UPGRADE_REQUIRED = http.HTTPStatus.UPGRADE_REQUIRED
PRECONDITION_REQUIRED = http.HTTPStatus.PRECONDITION_REQUIRED
TOO_MANY_REQUESTS = http.HTTPStatus.TOO_MANY_REQUESTS
REQUEST_HEADER_FIELDS_TOO_LARGE = http.HTTPStatus.REQUEST_HEADER_FIELDS_TOO_LARGE
UNAVAILABLE_FOR_LEGAL_REASONS = http.HTTPStatus.UNAVAILABLE_FOR_LEGAL_REASONS
INTERNAL_SERVER_ERROR = http.HTTPStatus.INTERNAL_SERVER_ERROR
NOT_IMPLEMENTED = http.HTTPStatus.NOT_IMPLEMENTED
BAD_GATEWAY = http.HTTPStatus.BAD_GATEWAY
SERVICE_UNAVAILABLE = http.HTTPStatus.SERVICE_UNAVAILABLE
GATEWAY_TIMEOUT = http.HTTPStatus.GATEWAY_TIMEOUT
HTTP_VERSION_NOT_SUPPORTED = http.HTTPStatus.HTTP_VERSION_NOT_SUPPORTED
VARIANT_ALSO_NEGOTIATES = http.HTTPStatus.VARIANT_ALSO_NEGOTIATES
INSUFFICIENT_STORAGE = http.HTTPStatus.INSUFFICIENT_STORAGE
LOOP_DETECTED = http.HTTPStatus.LOOP_DETECTED
NOT_EXTENDED = http.HTTPStatus.NOT_EXTENDED
NETWORK_AUTHENTICATION_REQUIRED = http.HTTPStatus.NETWORK_AUTHENTICATION_REQUIRED

# Mapping status codes to official W3C names
responses = {int(v): v.phrase for v in http.HTTPStatus}

# maximal line length when calling readline().
_MAXLINE = 65536
_MAXHEADERS = 100

# Data larger than this will be read in chunks, to prevent extreme
# overallocation.
_MIN_READ_BUF_SIZE = 1 << 20

# The timeout of a connection that leaves the socket module's default in place.
# A parameter default is a literal, so this stands in for socket._GLOBAL_DEFAULT_TIMEOUT.
_GLOBAL_DEFAULT_TIMEOUT = -1.0

# We always set the Content-Length header for these methods because some
# servers will otherwise respond with a 411
_METHODS_EXPECTING_BODY = {'PATCH', 'POST', 'PUT'}


class HTTPException(Exception):
    # Subclasses that define an __init__ must call Exception.__init__
    # or define self.args.  Otherwise, str() will fail.
    pass


class NotConnected(HTTPException):
    pass


class InvalidURL(HTTPException):
    pass


class UnknownProtocol(HTTPException):
    def __init__(self, version: str) -> None:
        super().__init__(version)
        self.version = version


class UnknownTransferEncoding(HTTPException):
    pass


class UnimplementedFileMode(HTTPException):
    pass


class IncompleteRead(HTTPException):
    def __init__(self, partial: bytes, expected: int | None = None) -> None:
        super().__init__()
        self.partial = partial
        self.expected = expected

    def _describe(self) -> str:
        expected = self.expected
        if expected is not None:
            e = ', %i more expected' % expected
        else:
            e = ''
        return '%s(%i bytes read%s)' % (type(self).__name__,
                                        len(self.partial), e)

    def __repr__(self) -> str:
        return self._describe()

    def __str__(self) -> str:
        return self._describe()


class ImproperConnectionState(HTTPException):
    pass


class CannotSendRequest(ImproperConnectionState):
    pass


class CannotSendHeader(ImproperConnectionState):
    pass


class ResponseNotReady(ImproperConnectionState):
    pass


class BadStatusLine(HTTPException):
    def __init__(self, line: str) -> None:
        text = line if line else repr(line)
        super().__init__(text)
        self.line = text


class LineTooLong(HTTPException):
    def __init__(self, line_type: str) -> None:
        super().__init__("got more than %d bytes when reading %s"
                         % (_MAXLINE, line_type))


class RemoteDisconnected(ConnectionResetError, BadStatusLine):
    def __init__(self, message: str = "") -> None:
        # The state CPython reaches through BadStatusLine.__init__(self, "") and then
        # ConnectionResetError.__init__(self, message).
        super().__init__(message)
        self.line = "''"


# for backwards compatibility
error = HTTPException


def _is_legal_header_name(name: bytes) -> bool:
    """rb'[^:\\s][^:\\r\\n]*' matching the whole name."""
    if not name:
        return False
    first = name[0]
    if first == 58 or first == 32 or 9 <= first <= 13:
        return False
    for byte in name:
        if byte == 58 or byte == 13 or byte == 10:
            return False
    return True


def _is_illegal_header_value(value: bytes) -> bool:
    """rb'\\n(?![ \\t])|\\r(?![ \\t\\n])' found anywhere in the value."""
    n = len(value)
    for i in range(n):
        byte = value[i]
        if byte == 10:
            if i + 1 == n or (value[i + 1] != 32 and value[i + 1] != 9):
                return True
        elif byte == 13:
            if i + 1 == n or (value[i + 1] != 32 and value[i + 1] != 9
                              and value[i + 1] != 10):
                return True
    return False


def _disallowed_url_char(text: str) -> int:
    """The index of the first of [\\x00-\\x20\\x7f], or -1.

    These characters are not allowed within HTTP URL paths.
    See https://tools.ietf.org/html/rfc3986#section-3.3 and the
    https://tools.ietf.org/html/rfc3986#appendix-A pchar definition.
    Prevents CVE-2019-9740.  Includes control characters such as \\r\\n.
    We don't restrict chars above \\x7f as putrequest() limits us to ASCII.
    """
    for i in range(len(text)):
        code = ord(text[i])
        if code <= 0x20 or code == 0x7f:
            return i
    return -1


def _disallowed_method_char(text: str) -> int:
    """The index of the first of [\\x00-\\x1f], or -1. Prevents http header injection."""
    for i in range(len(text)):
        if ord(text[i]) <= 0x1f:
            return i
    return -1


def _encode(data: str, name: str = 'data') -> bytes:
    """Call data.encode("latin-1"); the codec's own UnicodeEncodeError reports a failure."""
    return data.encode("latin-1")


def _strip_ipv6_iface(enc_name: str) -> str:
    """Remove interface scope from IPv6 address."""
    enc_name, percent, _ = enc_name.partition("%")
    if percent:
        assert enc_name.startswith('['), enc_name
        enc_name += ']'
    return enc_name


def _ascii_or_idna(name: str) -> str:
    try:
        return str(name.encode("ascii"), "ascii")
    except UnicodeEncodeError:
        return str(name.encode("idna"), "ascii")


class HTTPMessage(email.message.Message):
    # The defects the header parser found, as email.message.Message.defects.
    defects: list[email.errors.MessageDefect]

    def __init__(self) -> None:
        super().__init__()
        self.defects = []

    # The getallmatchingheaders() method was only used by the CGI handler
    # that was removed in Python 3.15. However, since the public API was not
    # properly defined, it will be kept for backwards compatibility reasons.

    def getallmatchingheaders(self, name: str) -> list[str]:
        """Find all header lines matching a given header name.

        Look through the list of headers and find all lines matching a given
        header name (and their continuation lines).  A list of the lines is
        returned, without interpretation.  If the header does not occur, an
        empty list is returned.  If the header occurs multiple times, all
        occurrences are returned.  Case is not important in the header name.

        """
        name = name.lower() + ':'
        n = len(name)
        lst: list[str] = []
        hit = 0
        for line in self.keys():
            if line[:n].lower() == name:
                hit = 1
            elif not line[:1].isspace():
                hit = 0
            if hit:
                lst.append(line)
        return lst


def _read_headers(fp: io.BufferedReader) -> list[bytes]:
    """Reads potential header lines into a list from a file pointer.

    Length of line is limited by _MAXLINE, and number of
    headers is limited by _MAXHEADERS.
    """
    headers: list[bytes] = []
    while True:
        line = fp.readline(_MAXLINE + 1)
        if len(line) > _MAXLINE:
            raise LineTooLong("header line")
        headers.append(line)
        if len(headers) > _MAXHEADERS:
            raise HTTPException("got more than %d headers" % _MAXHEADERS)
        if line in (b'\r\n', b'\n', b''):
            break
    return headers


def _split_lines(text: str) -> list[str]:
    """Lines with their endings, split after \\r\\n, \\n or \\r as the email parser does."""
    lines: list[str] = []
    start = 0
    i = 0
    n = len(text)
    while i < n:
        ch = text[i]
        if ch == "\n":
            i += 1
            lines.append(text[start:i])
            start = i
        elif ch == "\r":
            i += 1
            if i < n and text[i] == "\n":
                i += 1
            lines.append(text[start:i])
            start = i
        else:
            i += 1
    if start < n:
        lines.append(text[start:])
    return lines


def _is_header_line(line: str) -> bool:
    """email.feedparser.headerRE: '^(From |[\\041-\\071\\073-\\176]*:|[\\t ])'."""
    if line.startswith("From ") or line[:1] == "\t" or line[:1] == " ":
        return True
    for ch in line:
        if ch == ":":
            return True
        code = ord(ch)
        if code < 0o41 or code > 0o176:
            return False
    return False


def _header_source_parse(sourcelines: list[str]) -> tuple[str, str]:
    """The compat32 policy: the name, and the value with its continuation lines."""
    name, _, value = sourcelines[0].partition(':')
    value = value.lstrip(' \t')
    for line in sourcelines[1:]:
        value += line
    return (name, value.rstrip('\r\n'))


def _has_boundary(content_type: str) -> bool:
    for param in content_type.split(";")[1:]:
        name, sep, _ = param.partition("=")
        key = name.strip().lower()
        if sep and (key == "boundary" or key.startswith("boundary*")):
            return True
    return False


def _parse_header_lines(header_lines: list[bytes]) -> HTTPMessage:
    """
    Parses only RFC 5322 headers from header lines.

    The lines are read as bytes, since a text wrapper around the socket would
    buffer bytes of the body, and decoded as ISO-8859-1 for the header parser.
    The parse follows email.feedparser with the compat32 policy.
    """
    hstring = ""
    for header_line in header_lines:
        hstring += str(header_line, 'iso-8859-1')
    lines = _split_lines(hstring)
    message = HTTPMessage()
    count = len(lines)
    index = 0
    headers: list[str] = []
    while index < count:
        line = lines[index]
        if not _is_header_line(line):
            # The RFC defined header/body separator (a newline) is thrown away.
            # Any other line is part of the body.
            if line[:1] == "\r" or line[:1] == "\n":
                index += 1
            else:
                message.defects.append(email.errors.MissingHeaderBodySeparatorDefect())
            break
        headers.append(line)
        index += 1
    lastheader = ''
    lastvalue: list[str] = []
    last = len(headers) - 1
    for lineno in range(len(headers)):
        line = headers[lineno]
        # Check for continuation
        if line[0] == ' ' or line[0] == '\t':
            if not lastheader:
                # The first line of the headers was a continuation.  This
                # is illegal, so let's note the defect, store the illegal
                # line, and ignore it for purposes of headers.
                message.defects.append(email.errors.FirstHeaderLineIsContinuationDefect(line))
                continue
            lastvalue.append(line)
            continue
        if lastheader:
            name, value = _header_source_parse(lastvalue)
            message.set_raw(name, value)
            lastheader = ''
            lastvalue = []
        # Check for envelope header, i.e. unix-from
        if line.startswith('From '):
            if lineno == 0:
                # Strip off the trailing newline
                message.set_unixfrom(line.rstrip('\r\n'))
                continue
            elif lineno == last:
                # Something looking like a unix-from at the end - it's
                # probably the first line of the body, so push back the
                # line and stop.
                index -= 1
                break
            else:
                # Weirdly placed unix-from line.  Note this as a defect
                # and ignore it.
                message.defects.append(email.errors.MisplacedEnvelopeHeaderDefect(line))
                continue
        # Split the line on the colon separating field name from value.
        # There will always be a colon, because if there wasn't the part of
        # the parser that calls us would have started parsing the body.
        i = line.find(':')

        # If the colon is on the start of the line the header is clearly
        # malformed, but we might be able to salvage the rest of the
        # message. Track the error but keep going.
        if i == 0:
            message.defects.append(email.errors.InvalidHeaderDefect("Missing header name."))
            continue

        assert i > 0, "_parse_headers fed line with no : and no leading WS"
        lastheader = line[:i]
        lastvalue = [line]
    # Done with all the lines, so handle the last header.
    if lastheader:
        name, value = _header_source_parse(lastvalue)
        message.set_raw(name, value)
    payload = ""
    for body_line in lines[index:]:
        payload += body_line
    message.set_payload(payload)
    if message.get_content_maintype() == 'multipart':
        content_type = message.get('content-type')
        if content_type is None or not _has_boundary(content_type):
            # The message /claims/ to be a multipart but it has not
            # defined a boundary.
            message.defects.append(email.errors.NoBoundaryInMultipartDefect())
        else:
            encoding = message.get('content-transfer-encoding')
            if encoding is not None and encoding.lower() not in ('7bit', '8bit', 'binary'):
                message.defects.append(
                    email.errors.InvalidMultipartContentTransferEncodingDefect())
            # A header block has no body, so the start boundary is never seen.
            message.defects.append(email.errors.StartBoundaryNotFoundDefect())
        message.defects.append(email.errors.MultipartInvariantViolationDefect())
    return message


def parse_headers(fp: io.BufferedReader) -> HTTPMessage:
    """Parses only RFC 5322 headers from a file pointer."""
    headers = _read_headers(fp)
    return _parse_header_lines(headers)


def _chunk_size(line: bytes) -> int:
    text = str(line, 'iso-8859-1')
    i = text.find(";")
    if i >= 0:
        text = text[:i]  # strip chunk-extensions
    for ch in text:
        if ord(ch) > 127:
            raise ValueError("invalid literal for int() with base 16: %r" % (line,))
    return int(text, 16)


class HTTPResponse:

    # See RFC 2616 sec 19.6 and RFC 1945 sec 6 for details.

    # The bytes from the socket object are iso-8859-1 strings.
    # See RFC 2616 sec 2.2 which notes an exception for MIME-encoded
    # text following RFC 2047.  The basic status line parsing only
    # accepts iso-8859-1.

    fp: io.BufferedReader | None
    debuglevel: int
    _method: str | None
    headers: HTTPMessage | None
    msg: HTTPMessage | None
    version: int
    status: int
    code: int
    reason: str
    chunked: bool
    chunk_left: int | None
    length: int | None
    will_close: bool
    _closed: bool

    def __init__(self, sock: socket.socket, debuglevel: int = 0,
                 method: str | None = None, url: str | None = None) -> None:
        # If the response includes a content-length header, we need to
        # make sure that the client doesn't read more than the
        # specified number of bytes.  If it does, it will block until
        # the server times out and closes the connection.  This will
        # happen if a self.fp.read() is done (without a size) whether
        # self.fp is buffered or not.  So, no self.fp.read() by
        # clients unless they know what they are doing.
        self.fp = sock.makefile("rb")
        self.debuglevel = debuglevel
        self._method = method

        # The HTTPResponse object is returned via urllib.  The clients
        # of http and urllib expect different attributes for the
        # headers.  headers is used here and supports urllib.  msg is
        # provided as a backwards compatibility layer for http
        # clients.

        self.headers = self.msg = None

        # from the Status-Line of the response
        self.version = 0  # HTTP-Version
        self.status = 0   # Status-Code
        self.code = 0
        self.reason = _UNKNOWN  # Reason-Phrase

        self.chunked = False         # is "chunked" being used?
        self.chunk_left = None       # bytes left to read in current chunk
        self.length = None           # number of bytes left in response
        self.will_close = False      # conn will close at end of response
        self._closed = False

    def _reader(self, attribute: str) -> io.BufferedReader:
        """self.fp for a use that, as in CPython, fails on a closed response."""
        fp = self.fp
        if fp is None:
            raise AttributeError("'NoneType' object has no attribute '%s'" % attribute)
        return fp

    def _read_status(self) -> tuple[str, int, str]:
        line = str(self._reader("readline").readline(_MAXLINE + 1), "iso-8859-1")
        if len(line) > _MAXLINE:
            raise LineTooLong("status line")
        if self.debuglevel > 0:
            print("reply:", repr(line))
        if not line:
            # Presumably, the server closed the connection before
            # sending a valid response.
            raise RemoteDisconnected("Remote end closed connection without"
                                     " response")
        version = ""
        status_text = ""
        reason = ""
        parts = line.split(None, 2)
        if len(parts) == 3:
            version = parts[0]
            status_text = parts[1]
            reason = parts[2]
        elif len(parts) == 2:
            version = parts[0]
            status_text = parts[1]
        if not version.startswith("HTTP/"):
            self._close_conn()
            raise BadStatusLine(line)

        # The status code is a three-digit number
        try:
            status = int(status_text)
        except ValueError:
            raise BadStatusLine(line)
        if status < 100 or status > 999:
            raise BadStatusLine(line)
        return (version, status, reason)

    def begin(self) -> None:
        if self.headers is not None:
            # we've already started reading the response
            return

        # read until we get a non-100 response
        while True:
            version, status, reason = self._read_status()
            if status != CONTINUE:
                break
            # skip the header from the 100 response
            skipped_headers = _read_headers(self._reader("readline"))
            if self.debuglevel > 0:
                print("headers:", skipped_headers)

        self.code = self.status = status
        self.reason = reason.strip()
        if version in ("HTTP/1.0", "HTTP/0.9"):
            # Some servers might still return "0.9", treat it as 1.0 anyway
            self.version = 10
        elif version.startswith("HTTP/1."):
            self.version = 11   # use HTTP/1.1 code for HTTP/1.x where x>=1
        else:
            raise UnknownProtocol(version)

        headers = parse_headers(self._reader("readline"))
        self.headers = self.msg = headers

        if self.debuglevel > 0:
            for hdr, val in headers.items():
                print("header:", hdr + ":", val)

        # are we using the chunked-style of transfer encoding?
        tr_enc = headers.get("transfer-encoding")
        if tr_enc and tr_enc.lower() == "chunked":
            self.chunked = True
            self.chunk_left = None
        else:
            self.chunked = False

        # will the connection close at the end of the response?
        self.will_close = self._check_close()

        # do we have a Content-Length?
        # NOTE: RFC 2616, S4.4, #3 says we ignore this if tr_enc is "chunked"
        self.length = None
        length = headers.get("content-length")
        if length and not self.chunked:
            try:
                parsed = int(length)
            except ValueError:
                parsed = -1
            if parsed >= 0:  # ignore nonsensical negative lengths
                self.length = parsed

        # does the body have a fixed length? (of zero)
        if (status == NO_CONTENT or status == NOT_MODIFIED or
            100 <= status < 200 or      # 1xx codes
            self._method == "HEAD"):
            self.length = 0

        # if the connection remains open, and we aren't using chunked, and
        # a content-length was not provided, then assume that the connection
        # WILL close.
        if (not self.will_close and
            not self.chunked and
            self.length is None):
            self.will_close = True

    def _check_close(self) -> bool:
        headers = self.headers
        assert headers is not None
        conn = headers.get("connection")
        if self.version == 11:
            # An HTTP/1.1 proxy is assumed to stay open unless
            # explicitly closed.
            if conn and "close" in conn.lower():
                return True
            return False

        # Some HTTP/1.0 implementations have support for persistent
        # connections, using rules different than HTTP/1.1.

        # For older HTTP, Keep-Alive indicates persistent connection.
        if headers.get("keep-alive"):
            return False

        # At least Akamai returns a "Connection: Keep-Alive" header,
        # which was supposed to be sent by the client.
        if conn and "keep-alive" in conn.lower():
            return False

        # Proxy-Connection is a netscape hack.
        pconn = headers.get("proxy-connection")
        if pconn and "keep-alive" in pconn.lower():
            return False

        # otherwise, assume it will close
        return True

    def _close_conn(self) -> None:
        fp = self.fp
        self.fp = None
        if fp is not None:
            fp.close()

    @property
    def closed(self) -> bool:
        return self._closed

    def close(self) -> None:
        try:
            if not self._closed:
                # The stream is flushed, then marked closed, as io.IOBase.close does.
                fp = self.fp
                if fp is not None:
                    fp.flush()
                self._closed = True
        finally:
            if self.fp is not None:
                self._close_conn()

    # These implementations are for the benefit of io.BufferedReader.

    # XXX This class should probably be revised to act more like
    # the "raw stream" that BufferedReader expects.

    def flush(self) -> None:
        if self._closed:
            raise ValueError("I/O operation on closed file.")
        fp = self.fp
        if fp is not None:
            fp.flush()

    def readable(self) -> bool:
        """Always returns True"""
        return True

    def writable(self) -> bool:
        return False

    def seekable(self) -> bool:
        return False

    def __enter__(self) -> "HTTPResponse":
        if self._closed:
            raise ValueError("I/O operation on closed file.")
        return self

    def __exit__(self, exc_type: object, exc: object, tb: object) -> None:
        self.close()

    def __iter__(self) -> Iterator[bytes]:
        if self._closed:
            raise ValueError("I/O operation on closed file.")
        while True:
            line = self.readline()
            if not line:
                break
            yield line

    # End of "raw stream" methods

    def isclosed(self) -> bool:
        """True if the connection is closed."""
        # NOTE: it is possible that we will not ever call self.close(). This
        #       case occurs when will_close is TRUE, length is None, and we
        #       read up to the last byte, but NOT past it.
        #
        # IMPLIES: if will_close is FALSE, then self.close() will ALWAYS be
        #          called, meaning self.isclosed() is meaningful.
        return self.fp is None

    def read(self, amt: int | None = None) -> bytes:
        """Read and return the response body, or up to the next amt bytes."""
        fp = self.fp
        if fp is None:
            return b""

        if self._method == "HEAD":
            self._close_conn()
            return b""

        if self.chunked:
            return self._read_chunked(amt)

        length = self.length
        if amt is not None and amt >= 0:
            if length is not None and amt > length:
                # clip the read to the "end of response"
                amt = length
            s = fp.read(amt)
            if not s and amt:
                # Ideally, we would raise IncompleteRead if the content-length
                # wasn't satisfied, but it might break compatibility.
                self._close_conn()
            elif length is not None:
                length -= len(s)
                self.length = length
                if not length:
                    self._close_conn()
            return s
        else:
            # Amount is not given (unbounded read) so we must check self.length
            if length is None:
                s = fp.read()
            else:
                try:
                    s = self._safe_read(length)
                except IncompleteRead:
                    self._close_conn()
                    raise
                self.length = 0
            self._close_conn()        # we read everything
            return s

    def _read_next_chunk_size(self) -> int:
        # Read the next chunk size from the file
        line = self._reader("readline").readline(_MAXLINE + 1)
        if len(line) > _MAXLINE:
            raise LineTooLong("chunk size")
        try:
            return _chunk_size(line)
        except ValueError:
            # close the connection as protocol synchronisation is
            # probably lost
            self._close_conn()
            raise

    def _read_and_discard_trailer(self) -> None:
        # read and discard trailer up to the CRLF terminator
        ### note: we shouldn't have any trailers!
        while True:
            line = self._reader("readline").readline(_MAXLINE + 1)
            if len(line) > _MAXLINE:
                raise LineTooLong("trailer line")
            if not line:
                # a vanishingly small number of sites EOF without
                # sending the trailer
                break
            if line in (b'\r\n', b'\n', b''):
                break

    def _get_chunk_left(self) -> int | None:
        # return self.chunk_left, reading a new chunk if necessary.
        # chunk_left == 0: at the end of the current chunk, need to close it
        # chunk_left == None: No current chunk, should read next.
        # This function returns non-zero or None if the last chunk has
        # been read.
        chunk_left = self.chunk_left
        if not chunk_left: # Can be 0 or None
            if chunk_left is not None:
                # We are at the end of chunk, discard chunk end
                self._safe_read(2)  # toss the CRLF at the end of the chunk
            try:
                size = self._read_next_chunk_size()
            except ValueError:
                raise IncompleteRead(b'')
            if size == 0:
                # last chunk: 1*("0") [ chunk-extension ] CRLF
                self._read_and_discard_trailer()
                # we read everything; close the "file"
                self._close_conn()
                chunk_left = None
            else:
                chunk_left = size
            self.chunk_left = chunk_left
        return chunk_left

    def _read_chunked(self, amt: int | None = None) -> bytes:
        if amt is not None and amt < 0:
            amt = None
        value = b""
        try:
            while True:
                chunk_left = self._get_chunk_left()
                if chunk_left is None:
                    break
                if amt is not None and amt <= chunk_left:
                    value += self._safe_read(amt)
                    self.chunk_left = chunk_left - amt
                    break

                value += self._safe_read(chunk_left)
                if amt is not None:
                    amt -= chunk_left
                self.chunk_left = 0
            return value
        except IncompleteRead as exc:
            raise IncompleteRead(value) from exc

    def _safe_read(self, amt: int) -> bytes:
        """Read the number of bytes requested.

        This function should be used when <amt> bytes "should" be present for
        reading. If the bytes are truly not available (due to EOF), then the
        IncompleteRead exception can be used to detect the problem.
        """
        fp = self._reader("read")
        cursize = min(amt, _MIN_READ_BUF_SIZE)
        data = fp.read(cursize)
        if len(data) >= amt:
            return data
        if len(data) < cursize:
            raise IncompleteRead(data, amt - len(data))

        while True:
            # This is a geometric increase in read size (never more than
            # doubling out the current length of data per loop iteration).
            delta = min(cursize, amt - cursize)
            data += fp.read(delta)
            if len(data) >= amt:
                return data
            cursize += delta
            if len(data) < cursize:
                raise IncompleteRead(data, amt - len(data))

    def read1(self, n: int = -1) -> bytes:
        """Read with at most one underlying system call.  If at least one
        byte is buffered, return that instead.
        """
        fp = self.fp
        if fp is None or self._method == "HEAD":
            return b""
        if self.chunked:
            return self._read1_chunked(n)
        length = self.length
        if length is not None and (n < 0 or n > length):
            n = length
        result = fp.read1(n)
        if not result and n:
            self._close_conn()
        elif length is not None:
            length -= len(result)
            self.length = length
            if not length:
                self._close_conn()
        return result

    def peek(self, n: int = -1) -> bytes:
        # Having this enables IOBase.readline() to read more than one
        # byte at a time
        fp = self.fp
        if fp is None or self._method == "HEAD":
            return b""
        if self.chunked:
            return self._peek_chunked(n)
        return fp.peek(n)

    def readline(self, limit: int = -1) -> bytes:
        fp = self.fp
        if fp is None or self._method == "HEAD":
            return b""
        if self.chunked:
            # Fallback to IOBase readline which uses peek() and read()
            return self._readline_buffered(limit)
        length = self.length
        if length is not None and (limit < 0 or limit > length):
            limit = length
        result = fp.readline(limit)
        if not result and limit:
            self._close_conn()
        elif length is not None:
            length -= len(result)
            self.length = length
            if not length:
                self._close_conn()
        return result

    def _readline_buffered(self, limit: int) -> bytes:
        """io.IOBase.readline: read through peek() up to a newline or the limit."""
        result = b""
        while limit < 0 or len(result) < limit:
            nreadahead = 1
            readahead = self.peek(1)
            size = len(readahead)
            if size > 0:
                n = 0
                while True:
                    if n >= size or (limit >= 0 and n >= limit):
                        break
                    n += 1
                    if readahead[n - 1] == 10:
                        break
                nreadahead = n
            block = self.read(nreadahead)
            if not block:
                break
            result += block
            if result[-1] == 10:
                break
        return result

    def _read1_chunked(self, n: int) -> bytes:
        # Strictly speaking, _get_chunk_left() may cause more than one read,
        # but that is ok, since that is to satisfy the chunked protocol.
        chunk_left = self._get_chunk_left()
        if chunk_left is None or n == 0:
            return b''
        if not (0 <= n <= chunk_left):
            n = chunk_left # if n is negative or larger than chunk_left
        read = self._reader("read1").read1(n)
        self.chunk_left = chunk_left - len(read)
        if not read:
            raise IncompleteRead(b"")
        return read

    def _peek_chunked(self, n: int) -> bytes:
        # Strictly speaking, _get_chunk_left() may cause more than one read,
        # but that is ok, since that is to satisfy the chunked protocol.
        try:
            chunk_left = self._get_chunk_left()
        except IncompleteRead:
            return b'' # peek doesn't worry about protocol
        if chunk_left is None:
            return b'' # eof
        # peek is allowed to return more than requested.  Just request the
        # entire chunk, and truncate what we get.
        return self._reader("peek").peek(chunk_left)[:chunk_left]

    def fileno(self) -> int:
        return self._reader("fileno").fileno()

    def getheader(self, name: str, default: str | None = None) -> str | None:
        '''Returns the value of the header matching *name*.

        If there are multiple matching headers, the values are
        combined into a single string separated by commas and spaces.

        If no matching header is found, returns *default* or None if
        the *default* is not specified.

        If the headers are unknown, raises http.client.ResponseNotReady.

        '''
        headers = self.headers
        if headers is None:
            raise ResponseNotReady()
        values = headers.get_all(name)
        if values:
            return ', '.join(values)
        return default

    def getheaders(self) -> list[tuple[str, str]]:
        """Return list of (header, value) tuples."""
        headers = self.headers
        if headers is None:
            raise ResponseNotReady()
        return headers.items()

    # For compatibility with old-style urllib responses.

    def info(self) -> HTTPMessage | None:
        '''Returns the message holding the response headers.'''
        return self.headers

    def getcode(self) -> int:
        '''Return the HTTP status code that was sent with the response,
        or None if the URL is not an HTTP URL.

        '''
        return self.status


def _hostport(host: str, port: int | None, default_port: int) -> tuple[str, int]:
    """HTTPConnection._get_hostport, which __init__ runs before the object is complete."""
    if port is None:
        i = -1
        j = -1
        for index in range(len(host)):
            if host[index] == ':':
                i = index
            elif host[index] == ']':         # ipv6 addresses have [...]
                j = index
        if i > j:
            try:
                port = int(host[i+1:])
            except ValueError:
                if host[i+1:] == "": # http://foo.com:/ == http://foo.com/
                    port = default_port
                else:
                    raise InvalidURL("nonnumeric port: '%s'" % host[i+1:])
            host = host[:i]
        else:
            port = default_port
    if host and host[0] == '[' and host[-1] == ']':
        host = host[1:-1]

    return (host, port)


def _validate_host(host: str) -> None:
    """Validate a host so it doesn't contain control characters."""
    # Prevent CVE-2019-18348.
    at = _disallowed_url_char(host)
    if at >= 0:
        raise InvalidURL(f"URL can't contain control characters. {host!r} "
                         f"(found at least {host[at]!r})")


def _checked_hostport(host: str, port: int | None, default_port: int) -> tuple[str, int]:
    pair = _hostport(host, port, default_port)
    _validate_host(pair[0])
    return pair


class HTTPConnection:

    _http_vsn = 11
    _http_vsn_str = 'HTTP/1.1'

    default_port = HTTP_PORT
    auto_open = 1
    debuglevel = 0

    timeout: float | None
    source_address: tuple[str, int] | None
    blocksize: int
    sock: socket.socket | None
    _buffer: list[bytes]
    _HTTPConnection__response: HTTPResponse | None
    _HTTPConnection__state: str
    _method: str | None
    _tunnel_host: str | None
    _tunnel_port: int | None
    _tunnel_headers: dict[str, str]
    _raw_proxy_headers: list[bytes] | None
    host: str
    port: int

    @staticmethod
    def _get_content_length(body: bytes | str | None, method: str) -> int | None:
        """Get the content-length based on the body.

        If the body is None, we set Content-Length: 0 for methods that expect
        a body (RFC 7230, Section 3.3.2). We also set the Content-Length for
        any method if the body is a str or bytes-like object and not a file.
        """
        if body is None:
            # do an explicit check for not None here to distinguish
            # between unset and set but empty
            if method.upper() in _METHODS_EXPECTING_BODY:
                return 0
            else:
                return None
        return len(body)

    def __init__(self, host: str, port: int | None = None,
                 timeout: float | None = -1.0,
                 source_address: tuple[str, int] | None = None,
                 blocksize: int = 8192) -> None:
        self.timeout = timeout
        self.source_address = source_address
        self.blocksize = blocksize
        self.sock = None
        self._buffer = []
        self._HTTPConnection__response = None
        self._HTTPConnection__state = _CS_IDLE
        self._method = None
        self._tunnel_host = None
        self._tunnel_port = None
        self._tunnel_headers = {}
        self._raw_proxy_headers = None
        # A constructor only assigns fields, so one call splits and validates the host.
        (self.host, self.port) = _checked_hostport(host, port, self.default_port)

    def set_tunnel(self, host: str, port: int | None = None,
                   headers: dict[str, str] | None = None) -> None:
        """Set up host and port for HTTP CONNECT tunnelling.

        In a connection that uses HTTP CONNECT tunnelling, the host passed to
        the constructor is used as a proxy server that relays all communication
        to the endpoint passed to `set_tunnel`. This done by sending an HTTP
        CONNECT request to the proxy server when the connection is established.

        This method must be called before the HTTP connection has been
        established.

        The headers argument should be a mapping of extra HTTP headers to send
        with the CONNECT request.

        As HTTP/1.1 is used for HTTP CONNECT tunnelling request, as per the RFC
        (https://tools.ietf.org/html/rfc7231#section-4.3.6), a HTTP Host:
        header must be provided, matching the authority-form of the request
        target provided as the destination for the CONNECT request. If a
        HTTP Host: header is not provided via the headers argument, one
        is generated and transmitted automatically.
        """

        if self.sock is not None:
            raise RuntimeError("Can't set up tunnel for established connection")

        tunnel_host, tunnel_port = self._get_hostport(host, port)
        self._tunnel_host = tunnel_host
        self._tunnel_port = tunnel_port
        if headers:
            self._tunnel_headers = headers.copy()
        else:
            self._tunnel_headers.clear()

        if not any(header.lower() == "host" for header in self._tunnel_headers):
            encoded_host = str(tunnel_host.encode("idna"), "ascii")
            self._tunnel_headers["Host"] = "%s:%d" % (
                encoded_host, tunnel_port)

    def _get_hostport(self, host: str, port: int | None) -> tuple[str, int]:
        return _hostport(host, port, self.default_port)

    def set_debuglevel(self, level: int) -> None:
        self.debuglevel = level

    def _wrap_ipv6(self, ip: bytes) -> bytes:
        if b':' in ip and ip[0] != b'['[0]:
            return b"[" + ip + b"]"
        return ip

    def _tunnel(self) -> None:
        tunnel_host = self._tunnel_host
        tunnel_port = self._tunnel_port
        assert tunnel_host is not None and tunnel_port is not None
        if _disallowed_url_char(tunnel_host) >= 0:
            raise ValueError('Tunnel host can\'t contain control characters %r'
                             % (tunnel_host,))
        connect = (b"CONNECT " + self._wrap_ipv6(tunnel_host.encode("idna"))
                   + (":%d " % tunnel_port).encode("ascii")
                   + self._http_vsn_str.encode("ascii") + b"\r\n")
        headers = connect
        for header, value in self._tunnel_headers.items():
            header_bytes = header.encode("latin-1")
            value_bytes = value.encode("latin-1")
            if not _is_legal_header_name(header_bytes):
                raise ValueError('Invalid header name %r' % (header_bytes,))
            if _is_illegal_header_value(value_bytes):
                raise ValueError('Invalid header value %r' % (value_bytes,))
            headers += header_bytes + b": " + value_bytes + b"\r\n"
        headers += b"\r\n"
        # Making a single send() call instead of one per line encourages
        # the host OS to use a more optimal packet size instead of
        # potentially emitting a series of small packets.
        self.send(headers)

        sock = self.sock
        assert sock is not None
        response = HTTPResponse(sock, method=self._method)
        try:
            (version, code, message) = response._read_status()

            raw_proxy_headers = _read_headers(response._reader("readline"))
            self._raw_proxy_headers = raw_proxy_headers

            if self.debuglevel > 0:
                for raw_header in raw_proxy_headers:
                    print('header:', raw_header.decode())

            if code != http.HTTPStatus.OK:
                self.close()
                raise OSError(f"Tunnel connection failed: {code} {message.strip()}")

        finally:
            response.close()

    def get_proxy_response_headers(self) -> HTTPMessage | None:
        """
        Returns a dictionary with the headers of the response
        received from the proxy server to the CONNECT request
        sent to set the tunnel.

        If the CONNECT request was not sent, the method returns None.
        """
        raw_proxy_headers = self._raw_proxy_headers
        if raw_proxy_headers is not None:
            return _parse_header_lines(raw_proxy_headers)
        return None

    def connect(self) -> None:
        """Connect to the host and port specified in __init__."""
        timeout = self.timeout
        source_address = self.source_address
        if timeout is not None and timeout == _GLOBAL_DEFAULT_TIMEOUT:
            # No timeout was given: the socket keeps the module's default timeout.
            if source_address is None:
                sock = socket.create_connection((self.host, self.port))
            else:
                sock = socket.create_connection((self.host, self.port),
                                                source_address=source_address)
        elif source_address is None:
            sock = socket.create_connection((self.host, self.port), timeout)
        else:
            sock = socket.create_connection((self.host, self.port), timeout,
                                            source_address)
        self.sock = sock
        # Might fail in OSs that don't implement TCP_NODELAY
        try:
            sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        except OSError as e:
            if e.errno != errno.ENOPROTOOPT:
                raise

        if self._tunnel_host:
            self._tunnel()

    def close(self) -> None:
        """Close the connection to the HTTP server."""
        self._HTTPConnection__state = _CS_IDLE
        try:
            sock = self.sock
            if sock is not None:
                self.sock = None
                sock.close()   # close it manually... there may be other refs
        finally:
            response = self._HTTPConnection__response
            if response is not None:
                self._HTTPConnection__response = None
                response.close()

    def send(self, data: bytes) -> None:
        """Send 'data' to the server."""

        if self.sock is None:
            if self.auto_open:
                self.connect()
            else:
                raise NotConnected()

        if self.debuglevel > 0:
            print("send:", repr(data))
        sock = self.sock
        assert sock is not None
        sock.sendall(data)

    def _output(self, s: bytes) -> None:
        """Add a line of output to the current request buffer.

        Assumes that the line does *not* end with \\r\\n.
        """
        self._buffer.append(s)

    def _send_output(self, message_body: bytes | None = None,
                     encode_chunked: bool = False) -> None:
        """Send the currently buffered request and clear the buffer.

        Appends an extra \\r\\n to the buffer.
        A message_body may be specified, to be appended to the request.
        """
        msg = b""
        for line in self._buffer:
            msg += line + b"\r\n"
        msg += b"\r\n"
        self._buffer = []
        self.send(msg)

        if message_body is not None:
            if not message_body:
                if self.debuglevel > 0:
                    print('Zero length chunk ignored')
            else:
                chunk = message_body
                if encode_chunked and self._http_vsn == 11:
                    # chunked encoding
                    chunk = f'{len(chunk):X}\r\n'.encode('ascii') + chunk \
                        + b'\r\n'
                self.send(chunk)

            if encode_chunked and self._http_vsn == 11:
                # end chunked transfer
                self.send(b'0\r\n\r\n')

    def putrequest(self, method: str, url: str, skip_host: bool = False,
                   skip_accept_encoding: bool = False) -> None:
        """Send a request to the server.

        'method' specifies an HTTP request method, e.g. 'GET'.
        'url' specifies the object being requested, e.g. '/index.html'.
        'skip_host' if True does not add automatically a 'Host:' header
        'skip_accept_encoding' if True does not add automatically an
           'Accept-Encoding:' header
        """

        # if a prior response has been completed, then forget about it.
        response = self._HTTPConnection__response
        if response is not None and response.isclosed():
            self._HTTPConnection__response = None


        # in certain cases, we cannot issue another request on this connection.
        # this occurs when:
        #   1) we are in the process of sending a request.   (_CS_REQ_STARTED)
        #   2) a response to a previous request has signalled that it is going
        #      to close the connection upon completion.
        #   3) the headers for the previous response have not been read, thus
        #      we cannot determine whether point (2) is true.   (_CS_REQ_SENT)
        #
        # if there is no prior response, then we can request at will.
        #
        # if point (2) is true, then we will have passed the socket to the
        # response (effectively meaning, "there is no prior response"), and
        # will open a new one when a new request is made.
        #
        # Note: if a prior response exists, then we *can* start a new request.
        #       We are not allowed to begin fetching the response to this new
        #       request, however, until that prior response is complete.
        #
        if self._HTTPConnection__state == _CS_IDLE:
            self._HTTPConnection__state = _CS_REQ_STARTED
        else:
            raise CannotSendRequest(self._HTTPConnection__state)

        self._validate_method(method)

        # Save the method for use later in the response phase
        self._method = method

        url = url or '/'
        self._validate_path(url)

        request = '%s %s %s' % (method, url, self._http_vsn_str)

        self._output(self._encode_request(request))

        if self._http_vsn == 11:
            # Issue some standard headers for better HTTP/1.1 compliance

            if not skip_host:
                # this header is issued *only* for HTTP/1.1
                # connections. more specifically, this means it is
                # only issued when the client uses the new
                # HTTPConnection() class. backwards-compat clients
                # will be using HTTP/1.0 and those clients may be
                # issuing this header themselves. we should NOT issue
                # it twice; some web servers (such as Apache) barf
                # when they see two Host: headers

                # If we need a non-standard port,include it in the
                # header.  If the request is going through a proxy,
                # but the host of the actual URL, not the host of the
                # proxy.

                netloc = ''
                if url.startswith('http'):
                    netloc = urlsplit(url).netloc

                if netloc:
                    self.putheader('Host', _strip_ipv6_iface(_ascii_or_idna(netloc)))
                else:
                    tunnel_host = self._tunnel_host
                    tunnel_port = self._tunnel_port
                    if tunnel_host and tunnel_port is not None:
                        host = tunnel_host
                        port = tunnel_port
                    else:
                        host = self.host
                        port = self.port

                    host_enc = str(self._wrap_ipv6(_ascii_or_idna(host).encode("ascii")),
                                   "ascii")
                    if ":" in host:
                        host_enc = _strip_ipv6_iface(host_enc)

                    if port == self.default_port:
                        self.putheader('Host', host_enc)
                    else:
                        self.putheader('Host', "%s:%s" % (host_enc, port))

            # note: we are assuming that clients will not attempt to set these
            #       headers since *this* library must deal with the
            #       consequences. this also means that when the supporting
            #       libraries are updated to recognize other forms, then this
            #       code should be changed (removed or updated).

            # we only want a Content-Encoding of "identity" since we don't
            # support encodings such as x-gzip or x-deflate.
            if not skip_accept_encoding:
                self.putheader('Accept-Encoding', 'identity')

            # we can accept "chunked" Transfer-Encodings, but no others
            # NOTE: no TE header implies *only* "chunked"
            #self.putheader('TE', 'chunked')

            # if TE is supplied in the header, then it must appear in a
            # Connection header.
            #self.putheader('Connection', 'TE')

        else:
            # For HTTP/1.0, the server will assume "not chunked"
            pass

    def _encode_request(self, request: str) -> bytes:
        # ASCII also helps prevent CVE-2019-9740.
        return request.encode('ascii')

    def _validate_method(self, method: str) -> None:
        """Validate a method name for putrequest."""
        # prevent http header injection
        at = _disallowed_method_char(method)
        if at >= 0:
            raise ValueError(
                    f"method can't contain control characters. {method!r} "
                    f"(found at least {method[at]!r})")

    def _validate_path(self, url: str) -> None:
        """Validate a url for putrequest."""
        # Prevent CVE-2019-9740.
        at = _disallowed_url_char(url)
        if at >= 0:
            raise InvalidURL(f"URL can't contain control characters. {url!r} "
                             f"(found at least {url[at]!r})")

    def _validate_host(self, host: str) -> None:
        """Validate a host so it doesn't contain control characters."""
        _validate_host(host)

    def putheader(self, header: str, *values: str) -> None:
        """Send a request header line to the server.

        For example: h.putheader('Accept', 'text/html')
        """
        if self._HTTPConnection__state != _CS_REQ_STARTED:
            raise CannotSendHeader()

        header_bytes = header.encode('ascii')

        if not _is_legal_header_name(header_bytes):
            raise ValueError('Invalid header name %r' % (header_bytes,))

        value = b""
        first = True
        for one_value in values:
            value_bytes = one_value.encode('latin-1')
            if _is_illegal_header_value(value_bytes):
                raise ValueError('Invalid header value %r' % (value_bytes,))
            if first:
                first = False
            else:
                value += b'\r\n\t'
            value += value_bytes

        self._output(header_bytes + b': ' + value)

    def endheaders(self, message_body: bytes | None = None, *,
                   encode_chunked: bool = False) -> None:
        """Indicate that the last header line has been sent to the server.

        This method sends the request to the server.  The optional message_body
        argument can be used to pass a message body associated with the
        request.
        """
        if self._HTTPConnection__state == _CS_REQ_STARTED:
            self._HTTPConnection__state = _CS_REQ_SENT
        else:
            raise CannotSendHeader()
        self._send_output(message_body, encode_chunked=encode_chunked)

    def request(self, method: str, url: str, body: bytes | str | None = None,
                headers: dict[str, str] | None = None, *,
                encode_chunked: bool = False) -> None:
        """Send a complete request to the server."""
        if headers is None:
            headers = {}
        self._send_request(method, url, body, headers, encode_chunked)

    def _send_request(self, method: str, url: str, body: bytes | str | None,
                      headers: dict[str, str], encode_chunked: bool) -> None:
        # Honor explicitly requested Host: and Accept-Encoding: headers.
        header_names = {k.lower() for k in headers}
        self.putrequest(method, url, skip_host='host' in header_names,
                        skip_accept_encoding='accept-encoding' in header_names)

        # chunked encoding will happen if HTTP/1.1 is used and either
        # the caller passes encode_chunked=True or the following
        # conditions hold:
        # 1. content-length has not been explicitly set
        # 2. the body is a file or iterable, but not a str or bytes-like
        # 3. Transfer-Encoding has NOT been explicitly set by the caller

        if 'content-length' not in header_names:
            # only chunk body if not explicitly set for backwards
            # compatibility, assuming the client code is already handling the
            # chunking
            if 'transfer-encoding' not in header_names:
                # if content-length cannot be automatically determined, fall
                # back to chunked encoding
                encode_chunked = False
                content_length = self._get_content_length(body, method)
                if content_length is not None:
                    self.putheader('Content-Length', str(content_length))
        else:
            encode_chunked = False

        for hdr, value in headers.items():
            self.putheader(hdr, value)
        if body is None:
            self.endheaders(None, encode_chunked=encode_chunked)
        elif isinstance(body, str):
            # RFC 2616 Section 3.7.1 says that text default has a
            # default charset of iso-8859-1.
            self.endheaders(_encode(body, 'body'), encode_chunked=encode_chunked)
        else:
            self.endheaders(body, encode_chunked=encode_chunked)

    def getresponse(self) -> HTTPResponse:
        """Get the response from the server.

        If the HTTPConnection is in the correct state, returns an
        instance of HTTPResponse or of whatever object is returned by
        the response_class variable.

        If a request has not been sent or if a previous response has
        not be handled, ResponseNotReady is raised.  If the HTTP
        response indicates that the connection should be closed, then
        it will be closed before the response is returned.  When the
        connection is closed, the underlying socket is closed.
        """

        # if a prior response has been completed, then forget about it.
        prior = self._HTTPConnection__response
        if prior is not None and prior.isclosed():
            self._HTTPConnection__response = None
            prior = None

        # if a prior response exists, then it must be completed (otherwise, we
        # cannot read this response's header to determine the connection-close
        # behavior)
        #
        # note: if a prior response existed, but was connection-close, then the
        # socket and response were made independent of this HTTPConnection
        # object since a new request requires that we open a whole new
        # connection
        #
        # this means the prior response had one of two states:
        #   1) will_close: this connection was reset and the prior socket and
        #                  response operate independently
        #   2) persistent: the response was retained and we await its
        #                  isclosed() status to become true.
        #
        if self._HTTPConnection__state != _CS_REQ_SENT or prior is not None:
            raise ResponseNotReady(self._HTTPConnection__state)

        sock = self.sock
        assert sock is not None
        if self.debuglevel > 0:
            response = HTTPResponse(sock, self.debuglevel,
                                    method=self._method)
        else:
            response = HTTPResponse(sock, method=self._method)

        try:
            try:
                response.begin()
            except ConnectionError:
                self.close()
                raise
            self._HTTPConnection__state = _CS_IDLE

            if response.will_close:
                # this effectively passes the connection to the response
                self.close()
            else:
                # remember this, so we can tell when it is complete
                self._HTTPConnection__response = response

            return response
        except:
            response.close()
            raise


def _create_https_context(http_version: int) -> ssl.SSLContext:
    # Function also used by urllib.request to be able to set the check_hostname
    # attribute on a context object.
    context = ssl.create_default_context()
    # send ALPN extension to indicate HTTP/1.1 protocol
    if http_version == 11:
        context.set_alpn_protocols(['http/1.1'])
    return context


class HTTPSConnection(HTTPConnection):
    "This class allows communication via SSL."

    default_port = HTTPS_PORT

    _context: ssl.SSLContext

    def __init__(self, host: str, port: int | None = None,
                 *, timeout: float | None = -1.0,
                 source_address: tuple[str, int] | None = None,
                 context: ssl.SSLContext | None = None,
                 blocksize: int = 8192) -> None:
        super().__init__(host, port, timeout, source_address,
                         blocksize=blocksize)
        self._context = (context if context is not None
                         else _create_https_context(self._http_vsn))

    def connect(self) -> None:
        "Connect to a host on a given (SSL) port."

        super().connect()

        tunnel_host = self._tunnel_host
        if tunnel_host:
            server_hostname = tunnel_host
        else:
            server_hostname = self.host

        sock = self.sock
        assert sock is not None
        self.sock = self._context.wrap_socket(sock,
                                              server_hostname=server_hostname)
