import os
from os import system as run

print(run("exit 7"))
print(os.system(command=b"exit 0"))
print(run("kill -TERM $$"))
try:
    run("exit 1\0")
except ValueError as error:
    print(str(error))
