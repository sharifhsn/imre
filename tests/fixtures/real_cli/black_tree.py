"""Exercise Black's installed parse-tree implementation and its side effects."""

import sys

from blib2to3.pytree import Leaf, Node


def keep_child() -> Leaf:
    child = Leaf(1, "retained")
    Node(256, [child])
    return child


def check(case: str) -> None:
    if case == "empty":
        empty = Node(256, [], prefix="ignored")
        print(len(empty.children), repr(empty.prefix), empty.parent is None)
    elif case == "context":
        token = Leaf(1, "café", context=("  ", (7, 3)))
        print(token.lineno, token.column, repr(token.prefix), token.value)
    elif case == "override":
        token = Leaf(1, "café", context=(" ", (4, 9)), prefix="\t")
        print(token.lineno, token.column, repr(token.prefix), token.value)
    elif case == "prefix":
        child = Leaf(1, "a", prefix=" ")
        group = Node(256, [child], prefix="\t")
        print(child.parent is group, repr(child.prefix), repr(group.prefix))
    elif case == "retained":
        child = keep_child()
        parent = child.parent
        assert parent is not None
        print(parent.type, parent.children[0] is child)
    elif case == "nested":
        child = Leaf(1, "a")
        inner = Node(256, [child])
        outer = Node(257, [inner], prefix="  ")
        print(child.parent is inner, inner.parent is outer, repr(child.prefix))
    elif case == "copy":
        child = Leaf(1, "a")
        source: list[Node | Leaf] = [child]
        group = Node(256, source)
        source.clear()
        print(len(group.children), child.parent is group)
    elif case == "duplicate" or case == "occupied":
        first = Leaf(1, "a")
        second = first
        if case == "occupied":
            second = keep_child()
        try:
            Node(256, [first, second])
        except AssertionError as error:
            print(str(error))
            partial = first.parent
            assert partial is not None
            print(len(partial.children), second.parent is partial)
            try:
                print(partial.next_sibling_map is None)
            except AttributeError as missing:
                print(str(missing))
            try:
                print(partial.prev_sibling_map is None)
            except AttributeError as missing:
                print(str(missing))
        else:
            print("missing assertion")
    elif case == "invalid":
        child = Leaf(1, "untouched")
        try:
            Node(1, [child])
        except AssertionError as error:
            print(str(error), child.parent is None)
    elif case == "siblings":
        left = Leaf(1, "a")
        right = Leaf(1, "b")
        parent = Node(256, [left, right])
        print(parent.next_sibling_map is None, parent.prev_sibling_map is None)
        print(left.next_sibling is right, right.prev_sibling is left)
        print(left.prev_sibling is None, right.next_sibling is None)
        parent.invalidate_sibling_maps()
        print(parent.next_sibling_map is None, parent.prev_sibling_map is None)


check(sys.argv[1])
