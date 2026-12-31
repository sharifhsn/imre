class Holder:
    parse = int


item = Holder()
print(item.parse is int, Holder.parse is float)
item.parse = float
print(item.parse is int, item.parse is float, Holder.parse is int)
Holder.parse = bool
print(Holder.parse is bool, item.parse is float)
