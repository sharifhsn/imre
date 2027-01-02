// Text windows borrow their source. Element counts and byte offsets
// are kept separate. Walk only to the requested boundaries for forward
// windows, and never form a pointer outside the source.
static inline word relative_bound(word index, word n) {
    if (index < 0) index += n;
    return index < 0 ? 0 : index;
}
static inline word text_advance(text s, word byte, word count) {
    while (count && byte < s.n) {
        do { ++byte; } while (byte < s.n && continuation(s.p[byte]));
        --count;
    }
    return count ? -1 : byte;
}
static inline text affix_window(text s, word start, word end) {
    if (start < 0 || end < 0) {
        word n = text_len(s);
        start = relative_bound(start, n);
        end = relative_bound(end, n);
    }
    // An inverted or past-end window cannot match even an empty needle.
    if (start > end || start > s.n) return (text){NULL,-1};
    word first = text_advance(s,0,start);
    if (first < 0) return (text){NULL,-1};
    word last = end >= s.n ? s.n : text_advance(s,first,end-start);
    if (last < 0) last = s.n;
    return (text){first ? s.p+first : s.p,last-first};
}
static inline bool has_affix(text window, text needle, bool suffix) {
    if (needle.n > window.n) return false;
    if (!needle.n) return true;
    word offset = suffix ? window.n - needle.n : 0;
    return !memcmp(window.p+offset, needle.p, (size_t)needle.n);
}
