using System.Collections;
using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using System.Text;

namespace Imre.Managed;

internal sealed class PyKeyComparer : IEqualityComparer<object>
{
    public static readonly PyKeyComparer Instance = new();
    internal static readonly object NullKey = new();

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    internal static object Normalize(object? key) => key ?? NullKey;

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    internal static object? Denormalize(object key) => ReferenceEquals(key, NullKey) ? null : key;

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public new bool Equals(object? x, object? y)
    {
        if (ReferenceEquals(x, y)) return true;
        if (x is null || y is null) return false;
        if (x is string sx) return y is string sy && sx == sy;
        return EqualsOther(x, y);
    }

    [MethodImpl(MethodImplOptions.NoInlining)]
    private static bool EqualsOther(object x, object y)
    {
        if (x is PyInt ix)
        {
            if (y is PyInt iy) return PyInt.Eq(ix, iy);
            if (y is bool by) return PyInt.Eq(ix, new PyInt(by ? 1L : 0L));
            return false;
        }
        if (x is bool bx)
        {
            if (y is bool by) return bx == by;
            if (y is PyInt iy) return PyInt.Eq(new PyInt(bx ? 1L : 0L), iy);
            return false;
        }
#if IMRE_HAS_BYTES
        if (x is byte[] bax && y is byte[] bay)
            return bax.AsSpan().SequenceEqual(bay);
#endif
        if (x is List<object?> listX && y is List<object?> listY)
        {
            if (listX.Count != listY.Count) return false;
            for (int i = 0; i < listX.Count; i++)
            {
                if (!Runtime.EqValue(listX[i], listY[i])) return false;
            }
            return true;
        }
#if IMRE_HAS_INTLIST
        if (x is PyIntList intListX)
            return intListX.ListEquals(y);
        if (y is PyIntList intListY)
            return intListY.ListEquals(x);
#endif
        return x.Equals(y);
    }

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public int GetHashCode(object obj) =>
        obj is string s ? s.GetHashCode() : GetHashCodeOther(obj);

    [MethodImpl(MethodImplOptions.NoInlining)]
    private static int GetHashCodeOther(object obj)
    {
        if (obj is PyInt pi) return pi.GetHashCode();
        if (obj is bool b) return (b ? 1L : 0L).GetHashCode();
#if IMRE_HAS_BYTES
        if (obj is byte[] bytes)
        {
            var hash = new HashCode();
            hash.AddBytes(bytes);
            return hash.ToHashCode();
        }
#endif
        if (obj is List<object?> list)
        {
            var hash = new HashCode();
            hash.Add(list.Count);
            for (int i = 0; i < list.Count; i++)
                hash.Add(Instance.GetHashCode(Normalize(list[i])));
            return hash.ToHashCode();
        }
#if IMRE_HAS_INTLIST
        if (obj is PyIntList intList)
        {
            var hash = new HashCode();
            int n = intList.Count;
            hash.Add(n);
            for (int i = 0; i < n; i++)
                hash.Add(PyIntList.GetUnsafe(intList, i).GetHashCode());
            return hash.ToHashCode();
        }
#endif
        return obj.GetHashCode();
    }
}
