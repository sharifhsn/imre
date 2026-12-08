"""SIGINT during a blocking TLS recv raises KeyboardInterrupt, not InterruptedError.

Arguments: <port> <cafile>. The peer sends nothing, so recv() blocks until the signal.
"""
import os
import socket
import ssl
import subprocess
import sys

port = int(sys.argv[1])
context = ssl.create_default_context()
context.load_verify_locations(sys.argv[2])
sock = socket.create_connection(("127.0.0.1", port), 30)
tls = context.wrap_socket(sock, server_hostname="localhost")
subprocess.Popen(["sh", "-c", "sleep 1; kill -INT " + str(os.getpid())])
try:
    data = tls.recv(1)
    print("received", data)
except KeyboardInterrupt:
    print("KeyboardInterrupt")
except OSError as error:
    print("OSError " + str(error.errno))
tls.close()
