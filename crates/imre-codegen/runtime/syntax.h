// The Rust ABI borrows byte slices for the duration of a single call.
// Throw only after returning across the language boundary.
typedef struct { const char *data; size_t len; } im_bytes;
typedef struct { void *file; im_bytes message; size_t reserved; uint32_t root,indentation; } im_parse_result;
typedef struct { im_resource *owner; uint32_t row,slot; } im_syntax;
#ifdef __cplusplus
extern "C" {
#endif
extern im_parse_result imre_syntax_v1_parse(im_bytes,im_bytes,uint32_t,word,uint8_t);
extern void imre_syntax_v1_free(void *);
extern uint32_t imre_syntax_v1_kind(const void *,uint32_t);
extern word imre_syntax_v1_len(const void *,uint32_t,uint32_t);
extern uint32_t imre_syntax_v1_node(const void *,uint32_t,uint32_t,word);
extern word imre_syntax_v1_location(const void *,uint32_t,uint32_t);
#ifdef __cplusplus
}
#endif
static void im_release_file(void *raw,void *unused) {
    (void)unused;
    imre_syntax_v1_free(((im_resource *)raw)->payload);
}
static inline im_syntax im_parse(text source,text filename,text mode,word flags,word minor) {
    if (minor<INT_MIN || minor>INT_MAX) fail(&IM_OverflowError,"Python int too large to convert to C int");
    if (memchr(filename.p,0,(size_t)filename.n)) fail(&IM_ValueError,"embedded null character");
    uint32_t m;
    if (mode.n==4 && !memcmp(mode.p,"exec",4)) m=0;
    else if (mode.n==4 && !memcmp(mode.p,"eval",4)) m=1;
    else if (mode.n==6 && !memcmp(mode.p,"single",6)) m=2;
    else fail(&IM_ValueError,"compile() mode must be 'exec', 'eval' or 'single'");
    im_resource *owner=(im_resource *)atomic_heap(sizeof(im_resource));
    im_parse_result result=imre_syntax_v1_parse((im_bytes){source.p,(size_t)source.n},
        (im_bytes){filename.p,(size_t)filename.n},m,minor,(flags & 4096)!=0);
    im_hold(owner);
    if (!result.root) {
        char *msg=(char *)atomic_heap(result.message.len);
        memcpy(msg,result.message.data,result.message.len);
        imre_syntax_v1_free(result.file);
        raise_error(make_error(result.indentation?&IM_IndentationError:&IM_SyntaxError,(text){msg,(word)result.message.len}));
    }
    im_adopt(owner,result.file,result.reserved,im_release_file);
    return (im_syntax){owner,result.root,0};
}
static inline im_syntax im_children(im_syntax node,uint32_t slot) {
    node.slot=slot;
    return node;
}
static inline word im_children_len(im_syntax list) {
    word n=imre_syntax_v1_len(list.owner->payload,list.row,list.slot);
    im_hold(list.owner);
    if (n<0) fail(&IM_SystemError,"invalid syntax list projection");
    return n;
}
static inline im_syntax im_child(im_syntax node,uint32_t slot,word index) {
    uint32_t child=imre_syntax_v1_node(node.owner->payload,node.row,slot,index);
    im_hold(node.owner);
    if (!child) fail(&IM_SystemError,"invalid syntax node projection");
    return (im_syntax){node.owner,child,0};
}
static inline word im_position(im_syntax node,uint32_t slot) {
    word n=imre_syntax_v1_location(node.owner->payload,node.row,slot);
    im_hold(node.owner);
    if (n<0) fail(&IM_AttributeError,"syntax node has no location");
    return n;
}

#ifdef __cplusplus
extern "C" {
#endif
extern im_bytes imre_syntax_v1_name(uint32_t);
extern uint8_t imre_syntax_v1_is_a(uint32_t,uint32_t);
#ifdef __cplusplus
}
#endif
static inline word im_syntax_tag(im_syntax node) {
    uint32_t tag=imre_syntax_v1_kind(node.owner->payload,node.row);
    im_hold(node.owner);
    if (tag==UINT32_MAX) fail(&IM_SystemError,"invalid syntax node");
    return (word)tag;
}
static inline text im_syntax_name(word tag) {
    im_bytes s=imre_syntax_v1_name((uint32_t)tag);
    return (text){s.data,(word)s.len};
}
static inline im_syntax im_child_at(im_syntax list,word index) {
    word n=im_children_len(list);
    if (index<0) index+=n;
    if (index<0 || index>=n) fail(&IM_IndexError,"list index out of range");
    return im_child(list,list.slot,index);
}
