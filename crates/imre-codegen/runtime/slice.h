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

// Convert in the subscription operation. For an empty positive slice,
// first is still the insertion point. Saturation preserves all valid
// element indices. The negative stop sentinel differs from an explicit -1.
typedef struct { word first, count, stride; } section;
static inline word clip_index(word index, word length, bool reverse) {
    if (index < 0) {
        index += length;
        if (index < 0) return reverse ? -1 : 0;
    }
    if (index >= length) return reverse ? length-1 : length;
    return index;
}
static inline word slice_stride(word step) {
    if (!step) fail(&IM_ValueError,"slice step cannot be zero");
    // No representable sequence can take a second step of this magnitude.
    return step == INT64_MIN ? -INT64_MAX : step;
}
static inline section section_of(word length, word start, word stop, word step) {
    bool reverse = step < 0;
    word first = clip_index(start,length,reverse);
    word last = clip_index(stop,length,reverse);
    word delta = reverse ? first-last : last-first;
    word span = reverse ? -step : step;
    word count = delta <= 0 ? 0 : 1+(delta-1)/span;
    return (section){first,count,step};
}
// The caller supplies 0 <= k < count. This product is the difference
// between two nonnegative offsets, including for a negative stride.
static inline word section_offset(section r, word k) {
    return r.first+k*r.stride;
}
static inline text text_contiguous(text s, word start, word stop) {
    text result = affix_window(s,start,stop);
    return result.n < 0 ? (text){"",0} : result;
}

// The same bounds apply, with an O(1) map from elements to bytes.
static inline text byte_window(text s, word start, word end) {
    start=relative_bound(start,s.n);
    end=relative_bound(end,s.n);
    if (end>s.n) end=s.n;
    if (start>end) return (text){NULL,-1};
    return (text){start ? s.p+start : s.p,end-start};
}
static inline text bytes_contiguous(text s, word start, word stop) {
    text r=byte_window(s,start,stop);
    return r.n<=0 ? (text){"",0} : r;
}
