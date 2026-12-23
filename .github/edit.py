import re,sys
p,i=sys.argv[1:]; s=open(p).read()
# Add a statement to the body of the function in the middle of the file.
ms=list(re.finditer(r"\n    (?:pub(?:\(\w+\))? )?fn [^{;]*\{\n",s)); m=ms[len(ms)*int(i)//5]
print(m[0].strip()[:90]); s=s[:m.end()]+f"        std::hint::black_box({i}u32);\n"+s[m.end():]
open(p,"w").write(s)
