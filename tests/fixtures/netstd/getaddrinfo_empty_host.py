"""socket.getaddrinfo("") is a failed lookup, not the loopback or wildcard address."""
import socket

try:
    rows = socket.getaddrinfo("", 8080, 0, socket.SOCK_STREAM)
    print(len(rows))
except socket.gaierror as error:
    print("gaierror " + str(error.errno))
rows = socket.getaddrinfo("127.0.0.1", 8080, socket.AF_INET, socket.SOCK_STREAM)
print(len(rows), rows[0][4])
