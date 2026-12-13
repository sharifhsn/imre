using System.Collections;
using System.Runtime.CompilerServices;

namespace Imre.Managed;

// Contiguous unboxed Int64-fast-path backing store for checked `list[int]`.
// Invariant: `big` is null iff every element ever stored fits in signed Int64 (`small`).
// Once any arbitrary-precision PyInt is stored, the list promotes lazily to `big` (`PyInt[]`)
// and clears `small` to Array.Empty<long>().
public sealed partial class PyIntList : IList, ICollection, IEnumerable
{
    public long[] small;
    public PyInt[]? big;
    public int count;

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
    public static bool IsSmall(PyIntList list) => list.big is null;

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

    [MethodImpl(MethodImplOptions.NoInlining)]
    public static void GrowAndAppendInt64(PyIntList list, long value) =>
        list.AppendInt64Slow(value);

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
            Arrays.Fill(data, item, len);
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
                Arrays.Fill(data, v, len);
            return new PyIntList(data, len);
        }
        var bigData = new PyInt[len];
        Arrays.Fill(bigData, item, len);
        return new PyIntList(bigData, len);
    }

    public static object RepeatSmall(PyIntList list, long times) =>
        list.RepeatSmallCount(times);

    public static object RepeatCountPyInt(PyIntList list, PyInt times) =>
        list.Repeat(times);

    internal object Repeat(PyInt times)
    {
        if (!times.TryGetInt64(out long n))
            return times.IsPositive
                ? Runtime.Fail("OverflowError", "cannot fit 'int' into an index-sized integer")
                : new PyIntList();
        return RepeatSmallCount(n);
    }

    private object RepeatSmallCount(long n)
    {
        if (n <= 0 || count == 0) return new PyIntList();
        if (n > int.MaxValue / count)
            return Runtime.Fail("OverflowError", "cannot fit 'int' into an index-sized integer");
        int totalLen = (int)(count * n);
        if (big is null)
        {
            long[] data = new long[totalLen];
            if (count == 1)
            {
                long v = small[0];
                if (v != 0)
                    Arrays.Fill(data, v, totalLen);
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
}

/// Fill/grow helpers built on the non-generic Array.Copy. Array.Fill<T>/Array.Resize<T> over
/// long or PyInt are CoreLib generic instantiations that ReadyToRun images cannot carry, so each
/// first use would load the JIT; doubling copies keep the memmove speed.
internal static class Arrays
{
    public static void Fill(long[] data, long value, int len)
    {
        if (len == 0) return;
        data[0] = value;
        for (int filled = 1; filled < len; filled *= 2)
            Array.Copy(data, 0, data, filled, Math.Min(filled, len - filled));
    }

    public static void Fill(PyInt[] data, PyInt value, int len)
    {
        if (len == 0) return;
        data[0] = value;
        for (int filled = 1; filled < len; filled *= 2)
            Array.Copy(data, 0, data, filled, Math.Min(filled, len - filled));
    }

    public static void Resize(ref long[] data, int size)
    {
        var grown = new long[size];
        Array.Copy(data, grown, Math.Min(data.Length, size));
        data = grown;
    }

    public static void Resize(ref PyInt[] data, int size)
    {
        var grown = new PyInt[size];
        Array.Copy(data, grown, Math.Min(data.Length, size));
        data = grown;
    }
}
