import os

directory = os.path.realpath(".")
again = os.path.realpath(directory)
print(directory == again, directory is again)
