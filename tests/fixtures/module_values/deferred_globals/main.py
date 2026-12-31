import config


try:
    print(config.current())
except NameError as error:
    print("read", error)
try:
    config.advance()
except NameError as error:
    print("advance", error)
try:
    print(config.entry.count)
except AttributeError as error:
    print("attribute", error)
config.initialize(0)
previous = config.entry
print(config.current())
config.advance()
print(config.current())
config.initialize(5)
print(previous.count, config.entry.count, config.current())
