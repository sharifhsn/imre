import bundle

print(bundle.where().endswith("bundle/data.txt"))
print(bundle.where() == bundle.where())
for line in bundle.contents().splitlines():
    print(line)
print("end of body")
