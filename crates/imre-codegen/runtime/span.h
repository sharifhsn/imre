// Text and bytes have the same physical span. Only text decodes UTF-8.
// The caller keeps the backing store alive through any returned subview.
typedef struct { text chars; bool explicit_chars; } span_set;
static inline bool span_space(text c,bool binary) {
    unsigned char b=(unsigned char)c.p[0];
    if (binary) return ascii_space((char)b);
    if (b<128) return ascii_space((char)b) || (b>=0x1c && b<=0x1f);
    uint32_t cp=codepoint(c);
    for(size_t i=0;i<sizeof(decimal_spaces)/sizeof(decimal_spaces[0]);i++)
        if (cp==decimal_spaces[i]) return true;
    return false;
}
static inline text span_next(text s,word *pos,bool binary) {
    if (!binary) return text_next(s,pos);
    return (text){s.p+(*pos)++,1};
}
static inline bool span_isspace(text s,bool binary) {
    for (word i=0;i<s.n;) if (!span_space(span_next(s,&i,binary),binary)) return false;
    return s.n!=0;
}
static inline bool span_hit(text c,span_set set,bool binary) {
    if (!set.explicit_chars) return span_space(c,binary);
    return span_contains(set.chars,c);
}
static inline text span_strip(text s,span_set set,bool binary,bool left,bool right) {
    word a=0,b=s.n;
    if (left) {
        while(a<b) {
            word i=a;
            if (!span_hit(span_next(s,&i,binary),set,binary)) break;
            a=i;
        }
    }
    if (right) {
        while(a<b) {
            word i=b-1;
            if (!binary) while(i>a && continuation(s.p[i])) --i;
            if (!span_hit((text){s.p+i,b-i},set,binary)) break;
            b=i;
        }
    }
    return (text){s.p+a,b-a};
}
static inline text span_remove(text s,text needle,bool suffix) {
    if (!needle.n || needle.n>s.n) return s;
    const char *p=suffix?s.p+s.n-needle.n:s.p;
    if (memcmp(p,needle.p,(size_t)needle.n)) return s;
    return (text){suffix?s.p:s.p+needle.n,s.n-needle.n};
}

static inline bool span_break(text c,bool binary) {
    unsigned char b=(unsigned char)c.p[0];
    if (b=='\n'||b=='\r') return true;
    if (binary) return false;
    if (b<128) return b=='\v'||b=='\f'||(b>=0x1c && b<=0x1e);
    uint32_t cp=codepoint(c);
    return cp==0x85 || cp==0x2028 || cp==0x2029;
}
// Each successful step returns a subspan, including empty fields between
// separators. Only explicit split can have a trailing empty field.
static inline bool span_line(text s,word *pos,bool binary,bool keep,text *out) {
    word a=*pos;
    if (a>=s.n) return false;
    while (*pos<s.n) {
        word b=*pos;
        text c=span_next(s,pos,binary);
        if (span_break(c,binary)) {
            if (c.p[0]=='\r' && *pos<s.n && s.p[*pos]=='\n') ++*pos;
            *out=(text){s.p+a,(keep?*pos:b)-a};
            return true;
        }
    }
    *out=(text){s.p+a,s.n-a};
    return true;
}
static inline bool span_split(text s,word *pos,bool binary,span_set sep,word *limit,text *out) {
    word a=*pos;
    if (a<0) return false;
    if (sep.explicit_chars) {
        text x=sep.chars;
        if (*limit!=0) for(word b=a;b<=s.n-x.n;) {
            const char *p=(const char *)memchr(s.p+b,x.p[0],(size_t)(s.n-x.n-b+1));
            if (!p) break;
            b=(word)(p-s.p);
            if (x.n==1||!memcmp(p+1,x.p+1,(size_t)x.n-1)) {
                *out=(text){s.p+a,b-a};
                *pos=b+x.n;
                if (*limit>0) --*limit;
                return true;
            }
            ++b;
        }
    } else {
        while (a<s.n) {
            word b=a;
            if (!span_space(span_next(s,&b,binary),binary)) break;
            a=b;
        }
        if (a==s.n) return false;
        if (*limit!=0) for(word b=a;b<s.n;) {
            word prev=b;
            if (span_space(span_next(s,&b,binary),binary)) {
                *out=(text){s.p+a,prev-a};
                *pos=b;
                if (*limit>0) --*limit;
                return true;
            }
        }
    }
    *pos=-1;
    *out=(text){s.p+a,s.n-a};
    return true;
}

static inline text span_join(text sep,const text *parts,word count) {
    if (!count) return (text){"",0};
    if (count==1) return parts[0];
    word total;
    if (__builtin_mul_overflow(count-1,sep.n,&total)) fail(&IM_OverflowError,"join result too long");
    for(word i=0;i<count;i++)
        if (__builtin_add_overflow(total,parts[i].n,&total)) fail(&IM_OverflowError,"join result too long");
    if (!total) return (text){"",0};
    char *p=(char*)atomic_heap((size_t)total),*q=p;
    for(word i=0;i<count;i++) {
        if (i && sep.n) { memcpy(q,sep.p,(size_t)sep.n); q+=sep.n; }
        if (parts[i].n) { memcpy(q,parts[i].p,(size_t)parts[i].n); q+=parts[i].n; }
    }
    return (text){p,total};
}

// Both consumers share the same validation point and scan state. An
// empty separator raises even if the first pull would be unreachable.
typedef struct {text source; span_set sep; word pos, option;} span_parts;
static inline span_parts span_start(text s,span_set sep,word option) {
    if (sep.explicit_chars && !sep.chars.n) fail(&IM_ValueError,"empty separator");
    return (span_parts){s,sep,0,option};
}
static inline bool span_pull(span_parts *x,bool binary,bool lines,text *item) {
    if (lines) return span_line(x->source,&x->pos,binary,x->option!=0,item);
    return span_split(x->source,&x->pos,binary,x->sep,&x->option,item);
}
