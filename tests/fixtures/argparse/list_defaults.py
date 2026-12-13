import argparse


def run():
    parser = argparse.ArgumentParser(prog="list-defaults")
    parser.add_argument("--items", nargs="+", default=["λ", "x'y"], help="Defaults to %(default)s")
    parser.add_argument("--extra", nargs="*", default=[])
    args = parser.parse_args()
    args.items.append("end")
    print(args.items)
    print(args.extra)


run()
run()
