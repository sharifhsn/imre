import weakref
from records.impl import Counter

counter = Counter(11)
watch = weakref.proxy(counter)
try:
    print(watch.hits)
except AttributeError as error:
    print(str(error))
counter.hits = 19
print(watch.hits)
