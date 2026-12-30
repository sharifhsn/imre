class Defaults:
    timeout = 30


__class__ = Defaults


class Client:
    startup_timeout = __class__.timeout
    timeout = 10

    @staticmethod
    def default_timeout():
        return __class__.timeout


class LocalClient(Client):
    timeout = 1


print(Client.startup_timeout)
print(Client.default_timeout(), LocalClient.default_timeout())
