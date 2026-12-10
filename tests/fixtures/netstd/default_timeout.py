"""socket.setdefaulttimeout() is what new sockets start with, and getdefaulttimeout() reports it."""
import socket
from typing import Optional


def show(label: str, value: Optional[float]) -> None:
    if value is None:
        print(label, "None")
    else:
        print(label, value)


show("initial default:", socket.getdefaulttimeout())
socket.setdefaulttimeout(5)
show("default:", socket.getdefaulttimeout())
listener = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
show("new socket:", listener.gettimeout())
listener.bind(("127.0.0.1", 0))
listener.listen(4)
address = ("127.0.0.1", listener.getsockname()[1])

client = socket.create_connection(address)
show("create_connection without a timeout:", client.gettimeout())
explicit = socket.create_connection(address, 2)
show("create_connection with a timeout:", explicit.gettimeout())
accepted, _ = listener.accept()
show("accepted:", accepted.gettimeout())

socket.setdefaulttimeout(None)
show("default after None:", socket.getdefaulttimeout())
second, _ = listener.accept()
show("accepted without a default:", second.gettimeout())
plain = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
show("new socket without a default:", plain.gettimeout())

try:
    socket.setdefaulttimeout(-1)
except ValueError as error:
    print("ValueError:", error)
socket.setdefaulttimeout(0.25)
show("fractional default:", socket.getdefaulttimeout())
quick = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
show("new socket:", quick.gettimeout())
client.close()
explicit.close()
accepted.close()
second.close()
plain.close()
quick.close()
listener.close()
