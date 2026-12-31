class Formatted:
    def __init__(self):
        self.path = "{v}".format(v=[1])


item = Formatted()
print(item.path)
print(item.path.upper())
