"""urllib.parse.urlparse, urlunparse and urldefrag."""
from urllib.parse import urldefrag, urlparse, urlunparse

for url in [
    "http://user:pw@example.com:8080/a/b;p?q=1#frag",
    "https://example.com",
    "//host/path;x=1/tail;y=2",
    "mailto:someone@example.com",
    "/relative/path;params?query",
    "http://[::1]:8443/v6;p",
    "",
]:
    parts = urlparse(url)
    print(parts.scheme, parts.netloc, parts.path, parts.params, parts.query, parts.fragment)
    print(parts.hostname)
    print(parts.port)
    print(parts.username)
    print(parts.password)
    print(parts.geturl(), urlunparse(parts) == parts.geturl())

parts = urlparse("http://example.com/a;b?c#d")
scheme, netloc, path, params, query, fragment = parts
print(scheme, netloc, path, params, query, fragment, len(parts))
print(parts[0], parts[3])
print(parts)
print(urlparse("www.example.com/x", "https"))
print(urlparse("http://example.com/a#b", allow_fragments=False))
print(urlparse(b"http://example.com/a;b?c#d"))

print(urlunparse(("https", "example.com", "/p", "x", "q=1", "f")))
print(urlunparse(("", "", "/only/path", "", "", "")))
print(urlunparse((b"http", b"h", b"/p", b"", b"q", b"")))

for url in ["http://example.com/a#frag", "http://example.com/a", "#only", ""]:
    result = urldefrag(url)
    print(result.url, result.fragment)
    print(result)
clean, fragment = urldefrag("http://example.com/x?y#z")
print(clean, fragment)
print(urldefrag(b"http://example.com/x#y"))
