import argparse


def label():
    parser = argparse.ArgumentParser()
    parser.add_argument("--label", default="reading")
    return parser.parse_args([]).label


parser = argparse.ArgumentParser()
parser.add_argument("-a", "--adjacency-list", type=str, required=True)
print(label())
args = parser.parse_args()
with open(args.adjacency_list) as source:
    print(source.readline().strip())
