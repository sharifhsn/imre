import argparse

parser = argparse.ArgumentParser(prog="copy")
parser.add_argument("count", type=int, metavar="N")
parser.add_argument("paths", nargs="*", metavar="FILE", help="copy %(metavar)s")
args = parser.parse_args()
print(args.count, len(args.paths))
