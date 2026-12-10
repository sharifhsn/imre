"""Scalar standard-library helpers used by HTTP clients."""
import binascii
import calendar
import hashlib
import os
import os.path
import random
import re
import time
from urllib.parse import unquote_plus

start = time.monotonic()
tick = time.perf_counter()
print(start > 0.0, tick > 0.0, time.monotonic() >= start, time.perf_counter() >= tick)

print(os.path.isfile("/etc/passwd"), os.path.isfile("/etc"), os.path.isfile("/no/such/file"))
print(os.path.isdir("/etc"), os.path.isdir("/etc/passwd"), os.path.isdir("/no/such/dir"))

os.environ["HOME"] = "/home/imre-test"
os.environ["NETSTD_NAME"] = "value"
print(os.path.expanduser("~"), os.path.expanduser("~/a/b"), os.path.expanduser("a/~"))
print(os.path.expanduser("~root/x") != "~root/x", os.path.expanduser("~no-such-user-here/x"))
print(os.path.expandvars("$NETSTD_NAME/${NETSTD_NAME}x/$NETSTD_MISSING/$"))
print(os.path.expandvars("plain"), os.path.expandvars("${NETSTD_NAME"), os.path.expandvars("$$NETSTD_NAME"))

token = os.urandom(16)
print(len(token), len(os.urandom(0)), token != os.urandom(16))
try:
    os.urandom(-1)
except ValueError as error:
    print("ValueError", error)

random.seed(7)
for low, high in [(1.0, 2.0), (-5.0, 5.0), (3.0, 3.0)]:
    value = random.uniform(low, high)
    print(low <= value <= high)
whole = random.uniform(2, 4)
print(2.0 <= whole <= 4.0)
random.seed(11)
first = random.uniform(0.0, 10.0)
random.seed(11)
print(first == random.uniform(0.0, 10.0))

print(binascii.hexlify(b"\x00\x01\xfe\xff"), binascii.hexlify(b""), binascii.b2a_hex(b"ab"))
print(calendar.timegm((2020, 1, 2, 3, 4, 5, 0, 0, 0)), calendar.timegm((1970, 1, 1, 0, 0, 0)))
print(calendar.timegm(time.gmtime(86400 * 365)), calendar.timegm((2000, 2, 29, 23, 59, 59)))
print(hashlib.md5(b"abc").hexdigest(), hashlib.md5().hexdigest())
digest = hashlib.md5(b"user:realm:")
digest.update(b"password")
print(digest.hexdigest(), digest.digest()[:4])
print(unquote_plus("a+b%20c%2Bd"), unquote_plus("caf%C3%A9+x"), unquote_plus("plain"))
print(re.escape("a.b*c[d]"), re.escape("x y-z_~#&"), re.escape(""))
