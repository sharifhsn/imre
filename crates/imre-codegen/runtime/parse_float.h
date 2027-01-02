// Preserve the original span for exceptions. Only text admits Unicode
// decimal characters and spaces. Bytes always use the ASCII grammar.
static char im_decimal_char(uint32_t cp) {
    size_t lo=0,hi=sizeof(decimal_zeros)/sizeof(decimal_zeros[0]);
    while (lo<hi) {
        size_t k=lo+(hi-lo)/2;
        if (cp<decimal_zeros[k]) hi=k;
        else if (cp-decimal_zeros[k]>9) lo=k+1;
        else return (char)('0'+cp-decimal_zeros[k]);
    }
    for (size_t i=0;i<sizeof(decimal_spaces)/sizeof(decimal_spaces[0]);++i)
        if (cp==decimal_spaces[i]) return ' ';
    return 0;
}
static inline bool im_digit(char c) {return '0'<=c && c<='9';}
static double parse_float(text s, bool binary) {
    char local[128];
    char *buf=s.n<(word)sizeof(local) ? local : (char *)malloc((size_t)s.n+1);
    if (!buf) fail(&IM_MemoryError,"float literal too large");
    word n=0;
    bool digit=false,separator=false,ok=true;
    for (word i=0;i<s.n;) {
        char c=s.p[i];
        if ((unsigned char)c>=128 && !binary) c=im_decimal_char(codepoint(text_next(s,&i)));
        else ++i;
        if (!c || (unsigned char)c>=128 || (separator && !im_digit(c))) {ok=false;break;}
        separator=(c=='_');
        if (separator && !digit) {ok=false;break;}
        digit=im_digit(c);
        // strtod also accepts hexadecimal floats and NaN payloads.
        // Neither is part of the Python constructor grammar.
        if (c=='x' || c=='X' || c=='(') {ok=false;break;}
        if (!separator) buf[n++]=c;
    }
    while (n && ascii_space(buf[n-1])) --n;
    buf[n]=0;
    char *end=NULL;
    double x=strtod(buf,&end);
    ok=ok && n && !separator && end==buf+n;
    if (buf!=local) free(buf);
    if (!ok) invalid_literal(s,binary,"could not convert string to float: ");
    return x;
}
