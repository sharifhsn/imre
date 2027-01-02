// Typed field projection. The tag numbers are supplied by the schema
// used by the native parser and compiler. Only the selected arm is read.
typedef struct { uint32_t tag,slot; bits value; im_bytes span; } im_field;
#ifdef __cplusplus
extern "C" {
#endif
extern int32_t imre_syntax_v1_edit(void *,uint32_t,im_bytes,uint32_t,word,im_bytes);
extern im_field imre_syntax_v1_field(const void *,uint32_t,uint32_t,word);
extern im_field imre_syntax_v1_find(const void *,uint32_t,im_bytes);
extern int32_t imre_syntax_v1_limbs(const void *,uint32_t,uint32_t,bits *,size_t);
#ifdef __cplusplus
}
#endif
static inline im_field im_field_at(im_syntax node,uint32_t slot,word index) {
    return imre_syntax_v1_field(node.owner->payload,node.row,slot,index);
}
static inline im_field im_find_field(im_syntax node,text key) {
    return imre_syntax_v1_find(node.owner->payload,node.row,(im_bytes){key.p,(size_t)key.n});
}
static inline word im_field_index(im_syntax list,word index) {
    word n=im_children_len(list);
    if(index<0) index+=n;
    if(index<0 || index>=n) fail(&IM_IndexError,"list index out of range");
    return index;
}
static _Noreturn void im_missing_field(im_syntax node,text key) {
    text name=im_syntax_name(im_syntax_tag(node));
    const char mid[]="' object has no attribute '";
    if (key.n<0 || key.n>INT64_MAX-name.n-64) fail(&IM_MemoryError,"attribute name too large");
    char *p=(char *)atomic_heap((size_t)(name.n+key.n)+sizeof(mid)+2);
    char *cur=p;
    *cur++='\'';
    memcpy(cur,name.p,(size_t)name.n); cur+=name.n;
    memcpy(cur,mid,sizeof(mid)-1); cur+=sizeof(mid)-1;
    memcpy(cur,key.p,(size_t)key.n); cur+=key.n;
    *cur++='\'';
    raise_error(make_error(&IM_AttributeError,(text){p,cur-p}));
}
static inline word im_edit_field(im_syntax node,text name,uint32_t tag,word number,text s) {
    int result=imre_syntax_v1_edit(node.owner->payload,node.row,
        (im_bytes){name.p,(size_t)name.n},tag,number,(im_bytes){s.p,(size_t)s.n});
    im_hold(node.owner);
    if (!result) im_missing_field(node,name);
    if (result==-2) fail(&IM_MemoryError,"syntax field capacity exceeded");
    if (result<0) fail(&IM_SystemError,"incompatible syntax replacement");
    return 0;
}
static inline text im_field_bytes(im_field f) {
    if(!f.span.len) return (text){"",0};
    char *data=(char *)atomic_heap(f.span.len);
    memcpy(data,f.span.data,f.span.len);
    return (text){data,(word)f.span.len};
}
#ifdef IM_WIDE
static integer im_field_wide(im_syntax node,im_field f) {
    size_t count=f.span.len;
    if(!count || count>PTRDIFF_MAX/sizeof(bits)) fail(&IM_SystemError,"invalid syntax literal");
    bits *data=(bits *)atomic_heap(count*sizeof(bits));
    int sign=imre_syntax_v1_limbs(node.owner->payload,node.row,f.slot,data,count);
    if(!sign) fail(&IM_SystemError,"invalid syntax digits");
    mpz_ptr z=fresh_z();
    mpz_import(z,count,-1,sizeof(bits),0,0,data);
    if (sign<0) mpz_neg(z,z);
    return normalize(z);
}
#endif
