"""urllib.parse.urldefrag keeps URL parts that are present but empty (CPython 3.14)."""
from urllib.parse import urldefrag

for url in [
    "http://example.com/path?#frag",
    "//#x",
    "http://h/p;#f",
    "HTTP://Example.com/a?b=1#c",
    "http://h#",
    "////x#f",
    " http://h/\tp?#f",
    "no-fragment?",
    "mailto:someone#x",
]:
    result = urldefrag(url)
    print(result.url, "|", result.fragment)

packed = urldefrag(b"http://h/p?#f")
print(packed.url, packed.fragment)
