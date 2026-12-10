"""urlparse splits ";params" off the last path segment for every scheme that uses them."""
from urllib.parse import urlparse

for url in [
    "rtsps://h/p;x=1?q#f",
    "rtsp://h/p;x=1?q#f",
    "rtspu://h/p;x=1",
    "sips://h/a;b/c;d=2",
    "git://h/p;x=1",
]:
    result = urlparse(url)
    print(result.scheme, result.path, "|", result.params)
