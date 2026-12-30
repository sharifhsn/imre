class Defaults:
    @staticmethod
    def _Net__timeout(): return 30
class Net(Defaults):
    @staticmethod
    def __timeout(): return 1
print(Net._Net__timeout())
