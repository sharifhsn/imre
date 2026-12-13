def chunks(data):
    for i in range(0, len(data), 2):
        print(", ".join(str(n) for n in data[i:i + 2]))


data = bytearray(b"\x00\x80\xff")
chunks(data)
copy = data[:]
copy.reverse()
copy.append(42)
print(bytes(data), bytes(copy), bytes(data[::-2]))
print(data[1], data[-1], len(data[8:]))
for i in [0, 2, -4, 2**99]:
    try:
        print(data[i])
    except IndexError as error:
        print(error)

for n in data:
    if n == 0:
        data.append(7)
    print(n)
try:
    print(bytes(data[::0]))
except ValueError as error:
    print(error)
