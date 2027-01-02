// A stream and its iterator are one managed allocation. The first field
// is the resource token. The C library does not retain any managed spans.
// A refill never overwrites published storage, so retained lines and
// dictionary keys are safe even after the stream is closed.
#include <sys/stat.h>
enum im_encoding { IM_UTF8, IM_ASCII, IM_LATIN1, IM_BINARY };
enum im_newline { IM_TRANSLATE, IM_UNIVERSAL, IM_LF, IM_CR, IM_CRLF };
typedef struct {
    im_resource owner;
    text chunk;
    word pos;
    enum im_encoding encoding;
    enum im_newline ending;
    bool read;
} im_file;

static _Noreturn void im_io_error(int code,text path) {
    const im_error_class *name;
    switch (code) {
        case ENOENT: name=&IM_FileNotFoundError; break;
        case EEXIST: name=&IM_FileExistsError; break;
        case EACCES: case EPERM: name=&IM_PermissionError; break;
        case EISDIR: name=&IM_IsADirectoryError; break;
        case ENOTDIR: name=&IM_NotADirectoryError; break;
        case EPIPE: name=&IM_BrokenPipeError; break;
        default: name=&IM_OSError;
    }
    char *msg=(char*)atomic_heap(256);
    int n=snprintf(msg,256,"[Errno %d] %s",code,strerror(code));
    if(n<0 || n>=256) fail(name,"I/O error");
    text detail={msg,n};
    if (path.p) {
        text data[]={detail,{": ",2},quote_text(path,false)};
        detail=join_text(3,data);
    }
    raise_error(make_error(name,detail));
}
static void im_finalize_file(void *owner,void *unused) {
    (void)unused;
    im_resource *token=(im_resource*)owner;
    if (token->payload) fclose((FILE*)token->payload);
}
static inline void im_file_open(im_file *f,text path,char mode,enum im_encoding enc,enum im_newline ending) {
    if (memchr(path.p,0,(size_t)path.n)) fail(&IM_ValueError,"embedded null byte");
    if (path.n==INT64_MAX) fail(&IM_OverflowError,"path too long");
    char *name=(char*)atomic_heap((size_t)path.n+1);
    memcpy(name,path.p,(size_t)path.n);
    name[path.n]=0;
    FILE *raw=fopen(name,mode=='r'?"rb":mode=='w'?"wb":mode=='a'?"ab":"wbx");
    if (!raw) im_io_error(errno,path);
    struct stat st;
    if (fstat(fileno(raw),&st)<0) {
        int e=errno; fclose(raw); im_io_error(e,path);
    }
    if (S_ISDIR(st.st_mode)) {
        fclose(raw); im_io_error(EISDIR,path);
    }
    f->encoding=enc;
    f->ending=ending;
    f->read=mode=='r';
    im_adopt(&f->owner,raw,0,im_finalize_file);
}
static inline FILE *im_stream(im_file *f) {
    if (!f->owner.payload) fail(&IM_ValueError,"I/O operation on closed file.");
    return (FILE*)f->owner.payload;
}
static inline word im_file_close(im_file *f) {
    FILE *raw=(FILE*)f->owner.payload;
    f->owner.payload=NULL;
    f->chunk=(text){0};
    f->pos=0;
    if (raw && fclose(raw)!=0) im_io_error(errno,(text){0});
    im_hold(&f->owner);
    return 0;
}
static inline bool im_file_capable(im_file *f,bool read) {
    if (f->read!=read) return false;
    if(!f->owner.payload) fail(&IM_ValueError,"I/O operation on closed file");
    return true;
}
static inline word im_file_flush(im_file *f) {
    if (f->encoding==IM_BINARY && !f->read && !f->owner.payload)
        fail(&IM_ValueError,"flush of closed file");
    FILE *raw=im_stream(f);
    if (!f->read && fflush(raw)!=0) im_io_error(errno,(text){0});
    im_hold(&f->owner);
    return 0;
}

// An incomplete UTF-8 scalar consumes at most three additional bytes.
// Check overlong encodings, surrogates and the Unicode upper bound before
// exposing a chunk to any of the unchecked native text operations.
static word im_utf8_chunk(FILE *raw,char *data,word n) {
    const unsigned char *p=(const unsigned char *)data;
    for(word i=0;i<n;) {
        unsigned b=p[i++];
        if (b<128) continue;
        if (b<0xc2 || b>0xf4) fail(&IM_UnicodeDecodeError,"invalid UTF-8 start byte");
        int more=b<0xe0?1:b<0xf0?2:3;
        for(int j=0;j<more;j++) {
            if (i==n) {
                int c=fgetc(raw);
                if (c==EOF) {
                    if (ferror(raw)) im_io_error(errno,(text){0});
                    fail(&IM_UnicodeDecodeError,"unexpected end of UTF-8 data");
                }
                data[n++]=(char)c;
            }
            unsigned c=p[i++];
            if (c<0x80 || c>=0xc0 || (j==0 && ((b==0xe0 && c<0xa0) ||
                (b==0xed && c>=0xa0) || (b==0xf0 && c<0x90) || (b==0xf4 && c>=0x90))))
                fail(&IM_UnicodeDecodeError,"invalid UTF-8 continuation byte");
        }
    }
    return n;
}

static bool im_file_fill(im_file *f) {
    FILE *raw=(FILE*)f->owner.payload;
    if (f->pos<f->chunk.n) return true;
    enum { CHUNK=8192 };
    char *data=(char*)atomic_heap(CHUNK+4);
    word n=(word)fread(data,1,CHUNK,raw);
    if(ferror(raw)) im_io_error(errno,(text){0});
    if(!n) { clearerr(raw); return false; }
    if ((f->ending==IM_TRANSLATE || f->ending==IM_UNIVERSAL || f->ending==IM_CRLF) &&
            data[n-1]=='\r') {
        int c=fgetc(raw);
        if (c=='\n') data[n++]='\n';
        else if (c!=EOF) {
            if (ungetc(c,raw)==EOF) fail(&IM_OSError,"file lookahead failed");
        } else if (ferror(raw)) im_io_error(errno,(text){0});
    }
    if (f->encoding==IM_UTF8) {
        n=im_utf8_chunk(raw,data,n);
    } else if (f->encoding!=IM_BINARY && !ascii_text((text){data,n})) {
        if (f->encoding==IM_ASCII) fail(&IM_UnicodeDecodeError,"non-ASCII file data");
        char *encoded=(char*)atomic_heap(2*(size_t)n);
        word end=0;
        for (word i=0;i<n;i++) {
            unsigned char ch=(unsigned char)data[i];
            if(ch>=128) {
                encoded[end++]=(char)(0xc0|(ch>>6));
                ch=0x80|(ch&63);
            }
            encoded[end++]=(char)ch;
        }
        n=end; data=encoded;
    }
    if (f->ending==IM_TRANSLATE) {
        char *cr=(char*)memchr(data,'\r',(size_t)n);
        if (cr) {
            word end=cr-data;
            for(word i=end;i<n;i++) {
                char b=data[i];
                if (b=='\r') {
                    b='\n';
                    if(i+1<n && data[i+1]=='\n') ++i;
                }
                data[end++]=b;
            }
            n=end;
        }
    }
    f->chunk=(text){data,n};
    f->pos=0;
    return true;
}

// Return the first terminator's exclusive byte offset, or zero.
// The refill policy keeps a paired CRLF together. A user-supplied
// size limit can still split the pair, as with TextIOWrapper.
static inline word im_line_end(text part,enum im_newline how) {
    const char *s=part.p;
    if (how==IM_UNIVERSAL) {
        for (word i=0;i<part.n;i++) {
            if (s[i]=='\n') return i+1;
            if (s[i]=='\r') return i+1+(i+1<part.n && s[i+1]=='\n');
        }
    } else if (how==IM_CRLF) {
        for (word i=1;i<part.n;i++)
            if (s[i]=='\n' && s[i-1]=='\r') return i+1;
    } else {
        char *end=(char*)memchr(s,how==IM_CR?'\r':'\n',(size_t)part.n);
        if (end) return end-s+1;
    }
    return 0;
}
static text im_file_read(im_file *f,word limit,bool line) {
    if(f->encoding==IM_BINARY) {
        if(!f->read) fail(&IM_UnsupportedOperation,"read");
        if(!f->owner.payload) fail(&IM_ValueError,line?"readline of closed file":"read of closed file");
        if(!line && limit < -1) fail(&IM_ValueError,"read length must be non-negative or -1");
    }
    im_stream(f);
    if (!f->read) fail(&IM_UnsupportedOperation,"not readable");
    text_writer w={0};
    text result={"",0};
    while (limit && im_file_fill(f)) {
        text part={f->chunk.p+f->pos,f->chunk.n-f->pos};
        bool binary=f->encoding==IM_BINARY;
        if (limit>0 && limit<part.n) {
            word bytes=binary?limit:text_advance(part,0,limit);
            if(bytes>=0) part.n=bytes;
        }
        word end=line ? im_line_end(part,f->ending) : 0;
        if (end) part.n=end;
        f->pos+=part.n;
        if (limit>0) limit-=binary?part.n:text_len(part);
        if (end || !limit) {
            if (!w.used) result=part;
            else write_span(&w,part);
            break;
        }
        write_span(&w,part);
    }
    im_hold(&f->owner);
    return w.used ? (text){w.data,w.used} : result;
}
static word im_file_write(im_file *f,text value) {
    if (f->encoding==IM_BINARY) {
        if(f->read) fail(&IM_UnsupportedOperation,"write");
        if(!f->owner.payload) fail(&IM_ValueError,"write to closed file");
    }
    FILE *raw=im_stream(f);
    if (f->read) fail(&IM_UnsupportedOperation,"not writable");
    word count=f->encoding==IM_BINARY ? value.n : text_len(value);
    if ((f->ending==IM_CR || f->ending==IM_CRLF) && memchr(value.p,'\n',(size_t)value.n)) {
        text_writer w={0};
        text replacement=f->ending==IM_CR ? (text){"\r",1} : (text){"\r\n",2};
        while(value.n) {
            char *p=(char*)memchr(value.p,'\n',(size_t)value.n);
            if (!p) { write_span(&w,value); break; }
            word n=p-value.p;
            write_span(&w,(text){value.p,n});
            write_span(&w,replacement);
            value.p+=n+1; value.n-=n+1;
        }
        value=(text){w.data,w.used};
    }
    if (f->encoding==IM_ASCII || f->encoding==IM_LATIN1) {
        if (!ascii_text(value)) {
            uint32_t max=f->encoding==IM_ASCII?127:255;
            char *bytes=(char*)atomic_heap((size_t)value.n);
            word used=0;
            for (word i=0;i<value.n;) {
                uint32_t ch=codepoint(text_next(value,&i));
                if (ch>max) fail(&IM_UnicodeEncodeError,"character outside encoding");
                bytes[used++]=(char)ch;
            }
            value=(text){bytes,used};
        }
    }
    if (value.n && fwrite(value.p,1,(size_t)value.n,raw)!=(size_t)value.n)
        im_io_error(errno,(text){0});
    im_hold(&f->owner);
    return count;
}
