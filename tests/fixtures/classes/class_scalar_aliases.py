class Converters:
    truth = bool
    show = str
    binary = bytes
    vector = list


c = Converters()
print(c.truth(0), c.truth("text"), c.show(14), c.show(-1))
print(c.binary(b"test"))
print(c.vector is list, Converters.vector.__name__)
