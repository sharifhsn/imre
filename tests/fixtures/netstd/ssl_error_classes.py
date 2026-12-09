"""ssl.SSLError is an OSError subclass of its own, not a name for OSError."""
import socket
import ssl

listener = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
listener.bind(("127.0.0.1", 0))
closed_port = listener.getsockname()[1]
listener.close()

try:
    socket.create_connection(("127.0.0.1", closed_port), 2)
except ssl.SSLError:
    print("handled as a TLS error")
except ConnectionRefusedError:
    print("refused")

try:
    open("/nonexistent/imre-netstd")
except ssl.SSLCertVerificationError:
    print("handled as a certificate error")
except FileNotFoundError:
    print("missing file")

print(issubclass(OSError, ssl.SSLError), issubclass(TimeoutError, ssl.SSLWantReadError))
print(issubclass(ssl.SSLError, OSError), issubclass(ssl.SSLEOFError, ssl.SSLError))
print(issubclass(ssl.SSLCertVerificationError, ssl.SSLError))
print(issubclass(ssl.SSLCertVerificationError, ValueError))
print(issubclass(ssl.SSLWantReadError, ssl.SSLWantWriteError))

try:
    raise ssl.SSLError("no TLS for you")
except OSError as error:
    print("SSLError caught as OSError:", isinstance(error, ssl.SSLError))

try:
    raise ssl.SSLCertVerificationError("untrusted")
except ValueError:
    print("SSLCertVerificationError caught as ValueError")

try:
    raise ssl.CertificateError("untrusted")
except ssl.SSLCertVerificationError:
    print("CertificateError caught as SSLCertVerificationError")

try:
    raise ssl.SSLZeroReturnError("closed")
except ssl.SSLWantReadError:
    print("SSLZeroReturnError caught as SSLWantReadError")
except ssl.SSLError:
    print("SSLZeroReturnError caught as SSLError")

for attempt in range(3):
    try:
        if attempt == 0:
            raise ssl.SSLWantReadError("read")
        if attempt == 1:
            raise ssl.SSLWantWriteError("write")
        raise ssl.SSLEOFError("eof")
    except ssl.SSLWantReadError:
        print("want read")
    except ssl.SSLWantWriteError:
        print("want write")
    except ssl.SSLError:
        print("other TLS error")

try:
    raise ConnectionResetError("reset")
except ssl.SSLSyscallError:
    print("ConnectionResetError caught as SSLSyscallError")
except OSError:
    print("ConnectionResetError is not a TLS error")
