class Reader:
    def __init__(self, stream):
        self.buffer = stream + '\0'
        self.pointer = 0
        self.line = 0

    def peek(self, index=0):
        return self.buffer[self.pointer + index]

    def forward(self, length=1):
        while length:
            ch = self.buffer[self.pointer]
            self.pointer += 1
            if ch == '\n':
                self.line += 1
            length -= 1


reader = Reader("ab\ncd")
print(reader.peek(), reader.peek(1))
reader.forward(3)
print(reader.peek(), reader.pointer, reader.line)
print(reader.peek(2) == '\0')
