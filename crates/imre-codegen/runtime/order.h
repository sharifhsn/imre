// Instantiate for an element layout with a proven native total order.
// A zero comparison never moves the right row ahead of the left one.
static inline bool before_ITEM(ITEM a, ITEM b, bool reverse) {
    int c=compare_ITEM(a,b);
    return reverse ? c>0 : c<0;
}
static inline void order_ITEM(ITEM *data, word length, bool reverse) {
    if (length<2) return;
    // Lists fit in PTRDIFF_MAX bytes, so doubling a width below n
    // cannot overflow size_t. Allocation sizes are checked separately.
    size_t n=(size_t)length;
    const size_t run=24;
    for (size_t base=0;base<n;base+=run) {
        size_t end=base+run<n ? base+run : n;
        for (size_t i=base+1;i<end;i++) {
            ITEM x=data[i];
            size_t j=i;
            while (j>base && before_ITEM(x,data[j-1],reverse)) {
                data[j]=data[j-1];
                --j;
            }
            data[j]=x;
        }
    }
    ITEM *tmp=NULL;
    for (size_t width=run;width<n;width*=2) {
        for (size_t base=0;base<n-width;base+=width*2) {
            size_t mid=base+width, end=mid+width<n ? mid+width : n;
            if (!before_ITEM(data[mid],data[mid-1],reverse)) continue;
            if (!tmp) tmp=(ITEM *)ALLOC(bytes_for(length,sizeof(ITEM)));
            memcpy(tmp,data+base,width*sizeof(ITEM));
            size_t i=0,j=mid,k=base;
            while (i<width && j<end) {
                if (before_ITEM(data[j],tmp[i],reverse)) data[k++]=data[j++];
                else data[k++]=tmp[i++];
            }
            if (i<width) memcpy(data+k,tmp+i,(width-i)*sizeof(ITEM));
        }
    }
}
