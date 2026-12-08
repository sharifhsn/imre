"""urllib.request.urlopen: a redirect, an HTTP error and an unknown scheme, against HOST PORT."""

from sys import argv

import urllib.request
import urllib.error


def main() -> None:
    base = "http://" + argv[1] + ":" + argv[2]
    page = urllib.request.urlopen(base + "/sub", timeout=5)
    print(page.status)
    print(page.geturl())
    print(page.read())
    page.close()
    try:
        urllib.request.urlopen(base + "/missing")
    except urllib.error.HTTPError as error:
        print(error.code, error)
    try:
        urllib.request.urlopen("foo://example.invalid/")
    except urllib.error.URLError as error:
        print(error.reason)


main()
