"""socket.create_connection lets KeyboardInterrupt out of an address attempt.

"localhost" resolves to ::1 and then 127.0.0.1. The ::1 listener's accept queue is
full, so the first attempt blocks in connect(); SIGINT arrives one second later.
Only an OSError moves create_connection on to the next address.
"""
import os
import socket
import subprocess

full = socket.socket(socket.AF_INET6, socket.SOCK_STREAM)
full.bind(("::1", 0))
full.listen(0)
port = full.getsockname()[1]
ready = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
ready.bind(("127.0.0.1", port))
ready.listen(8)



def fill() -> socket.socket:
    filler = socket.socket(socket.AF_INET6, socket.SOCK_STREAM)
    filler.settimeout(0.2)
    try:
        filler.connect(("::1", port))
    except OSError:
        pass
    return filler


# Fill the ::1 accept queue so that further SYNs are dropped.
first = fill()
second = fill()
third = fill()
fourth = fill()

subprocess.Popen(["sh", "-c", "sleep 1; kill -INT " + str(os.getpid())])
try:
    conn = socket.create_connection(("localhost", port), 15)
    print("connected", conn.getsockname()[0] == "127.0.0.1")
except KeyboardInterrupt:
    print("KeyboardInterrupt")
except OSError as error:
    print("OSError", error)
