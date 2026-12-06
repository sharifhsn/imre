using System.Collections;
using System.Runtime.CompilerServices;

namespace Imre.Managed;

// Contiguous unboxed Int64-fast-path backing store for checked `list[int]`.
// Invariant: `big` is null iff every element ever stored fits in signed Int64 (`small`).
// Once any arbitrary-precision PyInt is stored, the list promotes lazily to `big` (`PyInt[]`)
// and clears `small` to Array.Empty<long>().
public sealed class PyIntList : IList, ICollection, IEnumerable
{
    private long[] small;
    private PyInt[]? big;
    private int count;

    public PyIntList()
    {
        small = Array.Empty<long>();
    }

    public PyIntList(int capacity)
    {
        small = capacity > 0 ? new long[capacity] : Array.Empty<long>();
    }

    internal PyIntList(long[] data, int count)
    {
        small = data;
        this.count = count;
    }

    internal PyIntList(PyInt[] data, int count)
    {
        small = Array.Empty<long>();
        big = data;
        this.count = count;
    }

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static PyIntList New() => new();

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static PyIntList WithCapacity(int capacity) => new(capacity);

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static PyIntList FromObject(object? value) =>
        value is PyIntList list ? list : FromObjectSlow(value);

    [MethodImpl(MethodImplOptions.NoInlining)]
    private static PyIntList FromObjectSlow(object? value)
    {
        if (value is null)
            return null!;
        if (value is List<object?> concrete)
        {
            int len = concrete.Count;
            var result = new PyIntList(len);
            for (int i = 0; i < len; i++)
                AppendPyInt(result, PyInt.FromObject(concrete[i]!));
            return result;
        }
        var ilist = (IList)value;
        int n = ilist.Count;
        var converted = new PyIntList(n);
        for (int i = 0; i < n; i++)
            AppendPyInt(converted, PyInt.FromObject(ilist[i]!));
        return converted;
    }

    public int Count
    {
        [MethodImpl(MethodImplOptions.AggressiveInlining)]
        get => count;
    }

    public bool IsFixedSize => false;
    public bool IsReadOnly => false;
    public bool IsSynchronized => false;
    public object SyncRoot => this;

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static long Length(PyIntList list) => list.count;

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static bool ToBool(PyIntList list) => list.count != 0;

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static bool HasItems(PyIntList list) => list.count != 0;

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static int ResolveIndex(PyIntList list, long idx)
    {
        int c = list.count;
        if (idx < 0) idx += c;
        return (ulong)idx < (ulong)c ? (int)idx : -1;
    }

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static int ResolveIndexPyInt(PyIntList list, PyInt idx) =>
        idx.TryGetInt64(out long smallIdx) ? ResolveIndex(list, smallIdx) : -1;

    [MethodImpl(MethodImplOptions.NoInlining)]
    public static object IndexOutOfRange() => Runtime.Fail("IndexError", "list index out of range");

    [MethodImpl(MethodImplOptions.NoInlining)]
    public static object AssignIndexOutOfRange() => Runtime.Fail("IndexError", "list assignment index out of range");

    [MethodImpl(MethodImplOptions.NoInlining)]
    public static object PopEmpty() => Runtime.Fail("IndexError", "pop from empty list");

    [MethodImpl(MethodImplOptions.NoInlining)]
    public static object PopIndexOutOfRange() => Runtime.Fail("IndexError", "pop index out of range");

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static long GetUnsafeInt64(PyIntList list, int index) =>
        list.big is null ? list.small[index] : PyInt.ToInt64(list.big[index]);

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static PyInt GetUnsafe(PyIntList list, int index) =>
        list.big is null ? new PyInt(list.small[index]) : list.big[index];

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static long GetSmallInBoundsInt64(PyIntList list, long index) =>
        list.big is null ? list.small[(int)index] : PyInt.ToInt64(list.big[(int)index]);

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static PyInt GetSmallInBounds(PyIntList list, long index) =>
        list.big is null ? new PyInt(list.small[(int)index]) : list.big[(int)index];

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static long GetInBoundsInt64(PyIntList list, PyInt index) =>
        GetSmallInBoundsInt64(list, PyInt.ToInt64(index));

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static PyInt GetInBounds(PyIntList list, PyInt index) =>
        GetSmallInBounds(list, PyInt.ToInt64(index));

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static bool TrySetSmallInt64(PyIntList list, long idx, long value)
    {
        int c = list.count;
        if (idx < 0) idx += c;
        if ((ulong)idx >= (ulong)c)
            return false;
        if (list.big is null)
            list.small[(int)idx] = value;
        else
            list.big[(int)idx] = new PyInt(value);
        return true;
    }

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static bool TrySetSmall(PyIntList list, long idx, PyInt value)
    {
        int c = list.count;
        if (idx < 0) idx += c;
        if ((ulong)idx >= (ulong)c)
            return false;
        if (list.big is null && value.TryGetInt64(out long v))
        {
            list.small[(int)idx] = v;
            return true;
        }
        list.SetBigAt((int)idx, value);
        return true;
    }

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static bool TrySetPyIntInt64(PyIntList list, PyInt idx, long value) =>
        idx.TryGetInt64(out long smallIdx) && TrySetSmallInt64(list, smallIdx, value);

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static bool TrySetPyInt(PyIntList list, PyInt idx, PyInt value) =>
        idx.TryGetInt64(out long smallIdx) && TrySetSmall(list, smallIdx, value);

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static void AppendInt64(PyIntList list, long value)
    {
        if (list.big is null)
        {
            int c = list.count;
            long[] arr = list.small;
            if ((uint)c < (uint)arr.Length)
            {
                arr[c] = value;
                list.count = c + 1;
                return;
            }
        }
        list.AppendInt64Slow(value);
    }

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static void AppendPyInt(PyIntList list, PyInt value)
    {
        if (list.big is null && value.TryGetInt64(out long v))
        {
            int c = list.count;
            long[] arr = list.small;
            if ((uint)c < (uint)arr.Length)
            {
                arr[c] = v;
                list.count = c + 1;
                return;
            }
            list.AppendInt64Slow(v);
            return;
        }
        list.AppendBigSlow(value);
    }

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static long PopUnsafeInt64(PyIntList list)
    {
        int last = --list.count;
        if (list.big is null)
            return list.small[last];
        PyInt item = list.big[last];
        list.big[last] = default;
        return PyInt.ToInt64(item);
    }

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static PyInt PopUnsafe(PyIntList list)
    {
        int last = --list.count;
        if (list.big is null)
            return new PyInt(list.small[last]);
        PyInt item = list.big[last];
        list.big[last] = default;
        return item;
    }

    public static long PopAtUnsafeInt64(PyIntList list, int index) =>
        PyInt.ToInt64(PopAtUnsafe(list, index));

    public static PyInt PopAtUnsafe(PyIntList list, int index)
    {
        int newCount = --list.count;
        if (list.big is null)
        {
            long value = list.small[index];
            if (index < newCount)
                Array.Copy(list.small, index + 1, list.small, index, newCount - index);
            return new PyInt(value);
        }
        PyInt bigValue = list.big[index];
        if (index < newCount)
            Array.Copy(list.big, index + 1, list.big, index, newCount - index);
        list.big[newCount] = default;
        return bigValue;
    }

    public static object RepeatInt64(long item, long times)
    {
        if (times <= 0) return new PyIntList();
        if (times > int.MaxValue)
            return Runtime.Fail("OverflowError", "cannot fit 'int' into an index-sized integer");
        int len = (int)times;
        long[] data = new long[len];
        if (item != 0)
            Array.Fill(data, item);
        return new PyIntList(data, len);
    }

    public static object RepeatPyInt(PyInt item, PyInt times)
    {
        if (!times.TryGetInt64(out long n))
            return times.IsPositive
                ? Runtime.Fail("OverflowError", "cannot fit 'int' into an index-sized integer")
                : new PyIntList();
        if (n <= 0) return new PyIntList();
        if (n > int.MaxValue)
            return Runtime.Fail("OverflowError", "cannot fit 'int' into an index-sized integer");
        int len = (int)n;
        if (item.TryGetInt64(out long v))
        {
            long[] data = new long[len];
            if (v != 0)
                Array.Fill(data, v);
            return new PyIntList(data, len);
        }
        var bigData = new PyInt[len];
        Array.Fill(bigData, item);
        return new PyIntList(bigData, len);
    }

    internal object Repeat(PyInt times)
    {
        if (!times.TryGetInt64(out long n))
            return times.IsPositive
                ? Runtime.Fail("OverflowError", "cannot fit 'int' into an index-sized integer")
                : new PyIntList();
        if (n <= 0 || count == 0) return new PyIntList();
        long total = count * n;
        if (total > int.MaxValue)
            return Runtime.Fail("OverflowError", "cannot fit 'int' into an index-sized integer");
        int totalLen = (int)total;
        if (big is null)
        {
            long[] data = new long[totalLen];
            if (count == 1)
            {
                long v = small[0];
                if (v != 0)
                    Array.Fill(data, v);
            }
            else
            {
                int offset = 0;
                for (long i = 0; i < n; i++)
                {
                    Array.Copy(small, 0, data, offset, count);
                    offset += count;
                }
            }
            return new PyIntList(data, totalLen);
        }
        var bigData = new PyInt[totalLen];
        int bigOffset = 0;
        for (long i = 0; i < n; i++)
        {
            Array.Copy(big, 0, bigData, bigOffset, count);
            bigOffset += count;
        }
        return new PyIntList(bigData, totalLen);
    }

    public static void Extend(PyIntList target, PyIntList source) => target.AddRange(source);

    internal void AddRange(PyIntList source)
    {
        int srcCount = source.count;
        if (srcCount == 0)
            return;
        if (ReferenceEquals(this, source))
        {
            EnsureCapacity(checked(count * 2));
            if (big is null)
                Array.Copy(small, 0, small, count, srcCount);
            else
                Array.Copy(big, 0, big, count, srcCount);
            count += srcCount;
            return;
        }
        EnsureCapacity(checked(count + srcCount));
        if (big is null && source.big is null)
        {
            Array.Copy(source.small, 0, small, count, srcCount);
            count += srcCount;
            return;
        }
        if (big is null)
            PromoteToBig(count + srcCount);
        if (source.big is null)
        {
            for (int i = 0; i < srcCount; i++)
                big![count + i] = new PyInt(source.small[i]);
        }
        else
        {
            Array.Copy(source.big, 0, big!, count, srcCount);
        }
        count += srcCount;
    }

    public static PyIntList Concat(PyIntList left, PyIntList right)
    {
        int total = checked(left.count + right.count);
        if (total == 0) return new PyIntList();
        if (left.big is null && right.big is null)
        {
            long[] data = new long[total];
            Array.Copy(left.small, 0, data, 0, left.count);
            Array.Copy(right.small, 0, data, left.count, right.count);
            return new PyIntList(data, total);
        }
        var result = new PyIntList(total);
        result.AddRange(left);
        result.AddRange(right);
        return result;
    }

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    internal static int ClampSmallBound(long value, int length, bool reverse)
    {
        if (value < 0) value += length;
        int lo = reverse ? -1 : 0;
        int hi = reverse ? length - 1 : length;
        if (value < lo) return lo;
        if (value > hi) return hi;
        return (int)value;
    }

    internal static int ClampObjectBound(object? bound, int length, bool reverse, int fallback)
    {
        if (bound is null) return fallback;
        PyInt pi = PyInt.FromObject(bound);
        if (pi.TryGetInt64(out long v))
            return ClampSmallBound(v, length, reverse);
        return pi.IsPositive ? (reverse ? length - 1 : length) : (reverse ? -1 : 0);
    }

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    internal static int ComputeSliceCount(int first, int last, long step, out int stride)
    {
        if (step > 0)
        {
            if (first >= last) { stride = 0; return 0; }
            int diff = last - first;
            if (step == 1) { stride = 1; return diff; }
            if (step == 2) { stride = 2; return (diff + 1) >> 1; }
            if (step >= diff) { stride = 0; return 1; }
            stride = (int)step;
            return (diff - 1) / stride + 1;
        }
        if (first <= last) { stride = 0; return 0; }
        int rdiff = first - last;
        if (step == -1) { stride = -1; return rdiff; }
        if (step == -2) { stride = -2; return (rdiff + 1) >> 1; }
        if (step <= -(long)rdiff) { stride = 0; return 1; }
        stride = (int)step;
        return (rdiff - 1) / (-stride) + 1;
    }

    internal static bool TryResolveSliceObj(
        int length, object? start, object? stop, object? step,
        out int first, out int take, out int stride)
    {
        bool reverse;
        long stepSmall;
        bool hugeStep = false;
        if (step is null)
        {
            reverse = false;
            stepSmall = 1;
        }
        else
        {
            PyInt sp = PyInt.FromObject(step);
            if (sp.IsZero)
            {
                first = take = stride = 0;
                return false;
            }
            if (sp.TryGetInt64(out stepSmall))
            {
                reverse = stepSmall < 0;
            }
            else
            {
                reverse = !sp.IsPositive;
                hugeStep = true;
                stepSmall = reverse ? -1 : 1;
            }
        }
        first = ClampObjectBound(start, length, reverse, reverse ? length - 1 : 0);
        int last = ClampObjectBound(stop, length, reverse, reverse ? -1 : length);
        if (hugeStep)
        {
            stride = 0;
            take = reverse ? (first > last ? 1 : 0) : (first < last ? 1 : 0);
            return true;
        }
        take = ComputeSliceCount(first, last, stepSmall, out stride);
        return true;
    }

    public static PyIntList SliceSmall(PyIntList list, bool hasStart, long start, bool hasStop, long stop, long step)
    {
        int len = list.count;
        bool reverse = step < 0;
        int first = hasStart ? ClampSmallBound(start, len, reverse) : (reverse ? len - 1 : 0);
        int last = hasStop ? ClampSmallBound(stop, len, reverse) : (reverse ? -1 : len);
        int take = ComputeSliceCount(first, last, step, out int stride);
        return list.SliceResolved(first, take, stride);
    }

    public static PyIntList SliceStep(PyIntList list, object? start, object? stop, long step)
    {
        int len = list.count;
        bool reverse = step < 0;
        int first = ClampObjectBound(start, len, reverse, reverse ? len - 1 : 0);
        int last = ClampObjectBound(stop, len, reverse, reverse ? -1 : len);
        int take = ComputeSliceCount(first, last, step, out int stride);
        return list.SliceResolved(first, take, stride);
    }

    public object SliceObj(object? start, object? stop, object? step)
    {
        if (!TryResolveSliceObj(count, start, stop, step, out int first, out int take, out int stride))
            return Runtime.Fail("ValueError", "slice step cannot be zero");
        return SliceResolved(first, take, stride);
    }

    private PyIntList SliceResolved(int first, int take, int stride)
    {
        if (take == 0) return new PyIntList();
        if (big is null)
        {
            long[] dst = new long[take];
            long[] src = small;
            if (stride == 1)
            {
                Array.Copy(src, first, dst, 0, take);
            }
            else
            {
                int idx = first;
                for (int i = 0; i < take; i++, idx += stride)
                    dst[i] = src[idx];
            }
            return new PyIntList(dst, take);
        }
        return SliceResolvedBig(first, take, stride);
    }

    [MethodImpl(MethodImplOptions.NoInlining)]
    private PyIntList SliceResolvedBig(int first, int take, int stride)
    {
        var dst = new PyInt[take];
        PyInt[] src = big!;
        if (stride == 1)
        {
            Array.Copy(src, first, dst, 0, take);
        }
        else
        {
            int idx = first;
            for (int i = 0; i < take; i++, idx += stride)
                dst[i] = src[idx];
        }
        return new PyIntList(dst, take);
    }

    public static PyInt SliceSumSmall(PyIntList list, bool hasStart, long start, bool hasStop, long stop, long step)
    {
        int len = list.count;
        bool reverse = step < 0;
        int first = hasStart ? ClampSmallBound(start, len, reverse) : (reverse ? len - 1 : 0);
        int last = hasStop ? ClampSmallBound(stop, len, reverse) : (reverse ? -1 : len);
        int take = ComputeSliceCount(first, last, step, out int stride);
        return list.SliceSumResolved(first, take, stride);
    }

    public static PyInt SliceSumStep(PyIntList list, object? start, object? stop, long step)
    {
        int len = list.count;
        bool reverse = step < 0;
        int first = ClampObjectBound(start, len, reverse, reverse ? len - 1 : 0);
        int last = ClampObjectBound(stop, len, reverse, reverse ? -1 : len);
        int take = ComputeSliceCount(first, last, step, out int stride);
        return list.SliceSumResolved(first, take, stride);
    }

    public object SliceSumObj(object? start, object? stop, object? step)
    {
        if (!TryResolveSliceObj(count, start, stop, step, out int first, out int take, out int stride))
            return Runtime.Fail("ValueError", "slice step cannot be zero");
        return PyInt.Box(SliceSumResolved(first, take, stride));
    }

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    private PyInt SliceSumResolved(int first, int take, int stride)
    {
        if (take == 0) return default;
        if (big is null)
        {
            long[] src = small;
            long acc = 0;
            int idx = first;
            for (int n = 0; n < take; n++, idx += stride)
            {
                long v = src[idx];
                long next = unchecked(acc + v);
                if (((acc ^ next) & (v ^ next)) < 0)
                    return SliceSumOverflow(src, acc, idx, take - n, stride);
                acc = next;
            }
            return new PyInt(acc);
        }
        return SliceSumResolvedBig(first, take, stride);
    }

    [MethodImpl(MethodImplOptions.NoInlining)]
    private static PyInt SliceSumOverflow(long[] src, long acc, int idx, int remaining, int stride)
    {
        PyInt total = new PyInt(acc);
        for (int n = 0; n < remaining; n++, idx += stride)
            total = PyInt.Add(total, new PyInt(src[idx]));
        return total;
    }

    [MethodImpl(MethodImplOptions.NoInlining)]
    private PyInt SliceSumResolvedBig(int first, int take, int stride)
    {
        PyInt[] src = big!;
        PyInt total = default;
        int idx = first;
        for (int n = 0; n < take; n++, idx += stride)
            total = PyInt.Add(total, src[idx]);
        return total;
    }

    internal object ToBytes()
    {
        int len = count;
        if (len == 0) return Array.Empty<byte>();
        byte[] result = new byte[len];
        if (big is null)
        {
            long[] src = small;
            for (int i = 0; i < len; i++)
            {
                long v = src[i];
                if ((ulong)v > 255)
                    return Runtime.Fail("ValueError", "bytes must be in range(0, 256)");
                result[i] = (byte)v;
            }
            return result;
        }
        PyInt[] bigSrc = big;
        for (int i = 0; i < len; i++)
        {
            if (!bigSrc[i].TryGetInt64(out long v) || (ulong)v > 255)
                return Runtime.Fail("ValueError", "bytes must be in range(0, 256)");
            result[i] = (byte)v;
        }
        return result;
    }

    internal object? ExtendByteArray(PyByteArray dst)
    {
        int len = count;
        if (big is null)
        {
            long[] src = small;
            for (int i = 0; i < len; i++)
            {
                long v = src[i];
                if ((ulong)v > 255)
                    return Runtime.Fail("ValueError", "byte must be in range(0, 256)");
                dst.Add((byte)v);
            }
            return null;
        }
        PyInt[] bigSrc = big;
        for (int i = 0; i < len; i++)
        {
            if (!bigSrc[i].TryGetInt64(out long v) || (ulong)v > 255)
                return Runtime.Fail("ValueError", "byte must be in range(0, 256)");
            dst.Add((byte)v);
        }
        return null;
    }

    internal bool ListEquals(object? other)
    {
        if (ReferenceEquals(this, other)) return true;
        if (other is PyIntList otherInt)
        {
            if (count != otherInt.count) return false;
            if (big is null && otherInt.big is null)
                return small.AsSpan(0, count).SequenceEqual(otherInt.small.AsSpan(0, count));
            for (int i = 0; i < count; i++)
                if (!PyInt.Eq(GetUnsafe(this, i), GetUnsafe(otherInt, i)))
                    return false;
            return true;
        }
        if (other is List<object?> otherObj)
        {
            if (count != otherObj.Count) return false;
            for (int i = 0; i < count; i++)
                if (!Runtime.EqValue(PyInt.Box(GetUnsafe(this, i)), otherObj[i]))
                    return false;
            return true;
        }
        return false;
    }

    internal object? GetBoxedAt(long idx)
    {
        int c = count;
        if (idx < 0) idx += c;
        if ((ulong)idx >= (ulong)c)
            return Runtime.Fail("IndexError", "list index out of range");
        return big is null ? PyInt.Box(small[(int)idx]) : PyInt.Box(big[(int)idx]);
    }

    internal object? PopBoxed()
    {
        if (count == 0)
            return PopEmpty();
        int last = --count;
        if (big is null)
            return PyInt.Box(small[last]);
        PyInt item = big[last];
        big[last] = default;
        return PyInt.Box(item);
    }

    [MethodImpl(MethodImplOptions.NoInlining)]
    private void AppendInt64Slow(long value)
    {
        if (big is not null)
        {
            AppendBigSlow(new PyInt(value));
            return;
        }
        int newCap = small.Length == 0 ? 4 : small.Length * 2;
        Array.Resize(ref small, newCap);
        small[count++] = value;
    }

    [MethodImpl(MethodImplOptions.NoInlining)]
    private void AppendBigSlow(PyInt value)
    {
        if (big is null)
            PromoteToBig(Math.Max(small.Length, count + 1));
        if (count == big!.Length)
            Array.Resize(ref big, big.Length == 0 ? 4 : big.Length * 2);
        big[count++] = value;
    }

    [MethodImpl(MethodImplOptions.NoInlining)]
    private void SetBigAt(int index, PyInt value)
    {
        if (big is null)
            PromoteToBig(small.Length);
        big![index] = value;
    }

    [MethodImpl(MethodImplOptions.NoInlining)]
    private void PromoteToBig(int minCapacity)
    {
        int cap = Math.Max(minCapacity, 4);
        var promoted = new PyInt[cap];
        for (int i = 0; i < count; i++)
            promoted[i] = new PyInt(small[i]);
        big = promoted;
        small = Array.Empty<long>();
    }

    private void EnsureCapacity(int min)
    {
        if (big is null)
        {
            if (small.Length < min)
            {
                int next = small.Length == 0 ? 4 : small.Length * 2;
                if (next < min) next = min;
                Array.Resize(ref small, next);
            }
        }
        else if (big.Length < min)
        {
            int next = big.Length == 0 ? 4 : big.Length * 2;
            if (next < min) next = min;
            Array.Resize(ref big, next);
        }
    }

    public object? this[int index]
    {
        get
        {
            if ((uint)index >= (uint)count)
                throw new ArgumentOutOfRangeException(nameof(index));
            return big is null ? PyInt.Box(small[index]) : PyInt.Box(big[index]);
        }
        set
        {
            if ((uint)index >= (uint)count)
                throw new ArgumentOutOfRangeException(nameof(index));
            PyInt v = PyInt.FromObject(value!);
            if (big is null && v.TryGetInt64(out long s))
                small[index] = s;
            else
                SetBigAt(index, v);
        }
    }

    public int Add(object? value)
    {
        AppendPyInt(this, PyInt.FromObject(value!));
        return count - 1;
    }

    public void Clear()
    {
        if (big is not null && count > 0)
            Array.Clear(big, 0, count);
        count = 0;
    }

    public bool Contains(object? value) => IndexOf(value) >= 0;

    public int IndexOf(object? value)
    {
        if (value is not (PyInt or bool or System.Numerics.BigInteger))
            return -1;
        PyInt target = PyInt.FromObject(value);
        if (big is null)
        {
            if (!target.TryGetInt64(out long s))
                return -1;
            return Array.IndexOf(small, s, 0, count);
        }
        for (int i = 0; i < count; i++)
            if (PyInt.Eq(big[i], target))
                return i;
        return -1;
    }

    public void Insert(int index, object? value)
    {
        if ((uint)index > (uint)count)
            throw new ArgumentOutOfRangeException(nameof(index));
        PyInt v = PyInt.FromObject(value!);
        EnsureCapacity(count + 1);
        if (big is null && v.TryGetInt64(out long s))
        {
            if (index < count)
                Array.Copy(small, index, small, index + 1, count - index);
            small[index] = s;
            count++;
            return;
        }
        if (big is null)
            PromoteToBig(count + 1);
        if (index < count)
            Array.Copy(big!, index, big!, index + 1, count - index);
        big![index] = v;
        count++;
    }

    public void Remove(object? value)
    {
        int idx = IndexOf(value);
        if (idx >= 0)
            RemoveAt(idx);
    }

    public void RemoveAt(int index)
    {
        if ((uint)index >= (uint)count)
            throw new ArgumentOutOfRangeException(nameof(index));
        int newCount = --count;
        if (big is null)
        {
            if (index < newCount)
                Array.Copy(small, index + 1, small, index, newCount - index);
        }
        else
        {
            if (index < newCount)
                Array.Copy(big, index + 1, big, index, newCount - index);
            big[newCount] = default;
        }
    }

    public void CopyTo(Array array, int index)
    {
        for (int i = 0; i < count; i++)
            array.SetValue(this[i], index + i);
    }

    public IEnumerator GetEnumerator() => new Enumerator(this);

    private sealed class Enumerator(PyIntList list) : IEnumerator
    {
        private int index = -1;

        public object Current => list[index]!;

        public bool MoveNext()
        {
            int next = index + 1;
            if (next >= list.count)
                return false;
            index = next;
            return true;
        }

        public void Reset() => index = -1;
    }
}
