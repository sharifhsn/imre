using System.Globalization;
using System.Numerics;
using System.Runtime.CompilerServices;

namespace Imre.Managed;

// Compact arbitrary-precision Python integer.
// Canonical invariant: `big` is null iff the value fits in signed Int64 (`small`).
// When `big` is non-null, it holds a boxed BigInteger strictly outside [long.MinValue, long.MaxValue]
// and `small` is 0. Therefore default(PyInt) is canonical 0.
public readonly struct PyInt : IEquatable<PyInt>
{
    public readonly long small;
    public readonly object? big;

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public PyInt(long value)
    {
        small = value;
        big = null;
    }

    private PyInt(long small, object? big)
    {
        this.small = small;
        this.big = big;
    }

    public static PyInt Zero => default;
    public static PyInt One => new(1);

    private const long SmallCacheMin = -5;
    private const long SmallCacheMax = 256;

    private static class SmallCacheHolder
    {
        internal static readonly object[] Values = CreateSmallCache();

        private static object[] CreateSmallCache()
        {
            var cache = new object[(int)(SmallCacheMax - SmallCacheMin + 1)];
            for (int i = 0; i < cache.Length; i++)
                cache[i] = new PyInt(SmallCacheMin + i);
            return cache;
        }
    }

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static object Box(long value) =>
        (ulong)(value - SmallCacheMin) <= (ulong)(SmallCacheMax - SmallCacheMin)
            ? SmallCacheHolder.Values[(int)(value - SmallCacheMin)]
            : new PyInt(value);

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static object Box(PyInt value) =>
        value.big is null ? Box(value.small) : value;

    public bool IsZero
    {
        [MethodImpl(MethodImplOptions.AggressiveInlining)]
        get => big is null && small == 0;
    }

    public bool IsNonZero
    {
        [MethodImpl(MethodImplOptions.AggressiveInlining)]
        get => big is not null || small != 0;
    }

    public bool IsPositive
    {
        [MethodImpl(MethodImplOptions.AggressiveInlining)]
        get => big is null ? small > 0 : IsPositiveSlow();
    }

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public bool TryGetInt64(out long value)
    {
        value = small;
        return big is null;
    }

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static PyInt FromInt64(long value) => new(value);

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static long ToInt64(PyInt value) =>
        value.big is null ? value.small : ToInt64Slow(value);

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static bool ToBool(PyInt value) => value.big is not null || value.small != 0;

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static PyInt FromObject(object value) =>
        value is PyInt integer ? integer : FromObjectSlow(value);

    [MethodImpl(MethodImplOptions.NoInlining)]
    public static PyInt FromBigInteger(BigInteger value)
    {
        if (value >= long.MinValue && value <= long.MaxValue)
            return new PyInt((long)value);
        return new PyInt(0, value);
    }

    [MethodImpl(MethodImplOptions.NoInlining)]
    public BigInteger ToBigInteger() =>
        big is null ? new BigInteger(small) : (BigInteger)big;

    public static PyInt Parse(string value)
    {
        if (long.TryParse(value, NumberStyles.Integer, CultureInfo.InvariantCulture, out long parsed))
            return new PyInt(parsed);
        return ParseBig(value);
    }

    public static string Format(PyInt value) => value.ToString();

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static PyInt Add(PyInt a, PyInt b)
    {
        if (a.big is null && b.big is null)
        {
            long r = unchecked(a.small + b.small);
            if (((a.small ^ r) & (b.small ^ r)) >= 0)
                return new PyInt(r);
        }
        return AddSlow(a, b);
    }

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static PyInt Inc(PyInt a) =>
        a.big is null && a.small != long.MaxValue ? new PyInt(a.small + 1) : AddSlow(a, One);

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static bool RangeHasNext(PyInt cursor, PyInt stop, PyInt step) =>
        step.IsPositive ? Lt(cursor, stop) : Gt(cursor, stop);

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static PyInt FloorDivPow2(PyInt a, int shift) =>
        a.big is null ? new PyInt(a.small >> shift) : FloorDivPow2Slow(a, shift);

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static long ModPow2(PyInt a, long mask) =>
        a.big is null ? (a.small & mask) : ModPow2Slow(a, mask);

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static PyInt FloorDivSmall(PyInt a, long y)
    {
        if (a.big is null && !(a.small == long.MinValue && y == -1))
        {
            long q = a.small / y;
            long r = a.small % y;
            if (r != 0 && (r ^ y) < 0) q--;
            return new PyInt(q);
        }
        return FloorDivSmallBig(a, y);
    }

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static long ModSmall(PyInt a, long y)
    {
        if (a.big is null)
        {
            if (y == -1) return 0;
            long r = a.small % y;
            return (r != 0 && (r ^ y) < 0) ? r + y : r;
        }
        return ModSmallSlow(a, y);
    }

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static PyInt FloorDivNonZero(PyInt a, PyInt b)
    {
        if (a.big is null && b.big is null && !(a.small == long.MinValue && b.small == -1))
        {
            long q = a.small / b.small;
            long r = a.small % b.small;
            if (r != 0 && (r ^ b.small) < 0) q--;
            return new PyInt(q);
        }
        return FloorDivPairBig(a, b);
    }

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static PyInt ModNonZero(PyInt a, PyInt b)
    {
        if (a.big is null && b.big is null)
        {
            if (b.small == -1) return Zero;
            long r = a.small % b.small;
            if (r != 0 && (r ^ b.small) < 0) r += b.small;
            return new PyInt(r);
        }
        return ModPairBig(a, b);
    }

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static PyInt FloorDivSmallPair(long x, long y)
    {
        if (!(x == long.MinValue && y == -1))
        {
            long q = x / y;
            long r = x % y;
            if (r != 0 && (r ^ y) < 0) q--;
            return new PyInt(q);
        }
        return FloorDivSmallPairBig(x, y);
    }

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static PyInt Sub(PyInt a, PyInt b)
    {
        if (a.big is null && b.big is null)
        {
            long r = unchecked(a.small - b.small);
            if (((a.small ^ b.small) & (a.small ^ r)) >= 0)
                return new PyInt(r);
        }
        return SubSlow(a, b);
    }

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static bool TryMulInt64(long a, long b, out long result)
    {
        long high = Math.BigMul(a, b, out long low);
        result = low;
        return high == (low >> 63);
    }

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static PyInt Mul(PyInt a, PyInt b)
    {
        if (a.big is null && b.big is null)
        {
            long high = Math.BigMul(a.small, b.small, out long low);
            if (high == (low >> 63))
                return new PyInt(low);
        }
        return MulSlow(a, b);
    }

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static PyInt Neg(PyInt a)
    {
        if (a.big is null && a.small != long.MinValue)
            return new PyInt(-a.small);
        return NegSlow(a);
    }

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static PyInt Invert(PyInt a) =>
        a.big is null ? new PyInt(~a.small) : InvertSlow(a);

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static PyInt BitAnd(PyInt a, PyInt b) =>
        a.big is null && b.big is null ? new PyInt(a.small & b.small) : BitAndSlow(a, b);

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static PyInt BitOr(PyInt a, PyInt b) =>
        a.big is null && b.big is null ? new PyInt(a.small | b.small) : BitOrSlow(a, b);

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static PyInt BitXor(PyInt a, PyInt b) =>
        a.big is null && b.big is null ? new PyInt(a.small ^ b.small) : BitXorSlow(a, b);

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static bool Eq(PyInt a, PyInt b) =>
        a.big is null && b.big is null ? a.small == b.small : EqSlow(a, b);

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static bool Ne(PyInt a, PyInt b) => !Eq(a, b);

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static bool Lt(PyInt a, PyInt b) =>
        a.big is null && b.big is null ? a.small < b.small : CompareSlow(a, b) < 0;

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static bool Le(PyInt a, PyInt b) =>
        a.big is null && b.big is null ? a.small <= b.small : CompareSlow(a, b) <= 0;

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static bool Gt(PyInt a, PyInt b) =>
        a.big is null && b.big is null ? a.small > b.small : CompareSlow(a, b) > 0;

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static bool Ge(PyInt a, PyInt b) =>
        a.big is null && b.big is null ? a.small >= b.small : CompareSlow(a, b) >= 0;

    public bool Equals(PyInt other) => Eq(this, other);

    public override bool Equals(object? obj) =>
        obj is PyInt other ? Eq(this, other) : obj is not null && EqualsOther(this, obj);

    public override int GetHashCode() =>
        big is null ? small.GetHashCode() : GetHashCodeSlow();

    // Filled on first use: an eager 256-string table costs ~0.3 ms of startup in its class
    // constructor, and most programs print few distinct small integers.
    private static class IntStringCache
    {
        internal static readonly string?[] Values = new string?[256];
    }

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    internal static string FormatInt64(long value) =>
        (ulong)value < 256 ? IntStringCache.Values[(int)value] ?? CacheSmall((int)value) : value.ToString(CultureInfo.InvariantCulture);

    [MethodImpl(MethodImplOptions.NoInlining)]
    private static string CacheSmall(int value) =>
        IntStringCache.Values[value] = value.ToString(CultureInfo.InvariantCulture);

    public override string ToString() =>
        big is null ? FormatInt64(small) : ToStringSlow();

    public static implicit operator PyInt(long value) => new(value);
    public static implicit operator PyInt(BigInteger value) => FromBigInteger(value);
    public static implicit operator BigInteger(PyInt value) => value.ToBigInteger();

    [MethodImpl(MethodImplOptions.NoInlining)]
    private bool IsPositiveSlow() => ((BigInteger)big!).Sign > 0;

    [MethodImpl(MethodImplOptions.NoInlining)]
    private static long ToInt64Slow(PyInt value) => (long)(BigInteger)value.big!;

    [MethodImpl(MethodImplOptions.NoInlining)]
    private static PyInt FromObjectSlow(object value) =>
        value is bool flag ? new PyInt(flag ? 1L : 0L) : FromBigInteger((BigInteger)value);

    [MethodImpl(MethodImplOptions.NoInlining)]
    private static PyInt ParseBig(string value) =>
        FromBigInteger(BigInteger.Parse(value, CultureInfo.InvariantCulture));

    [MethodImpl(MethodImplOptions.NoInlining)]
    private static PyInt AddSlow(PyInt a, PyInt b) =>
        FromBigInteger(a.ToBigInteger() + b.ToBigInteger());

    [MethodImpl(MethodImplOptions.NoInlining)]
    private static PyInt FloorDivPow2Slow(PyInt a, int shift) =>
        FloorDivBig(a, BigInteger.One << shift);

    [MethodImpl(MethodImplOptions.NoInlining)]
    private static long ModPow2Slow(PyInt a, long mask)
    {
        BigInteger by = new BigInteger(mask) + BigInteger.One;
        BigInteger r = a.ToBigInteger() % by;
        if (r.Sign < 0) r += by;
        return (long)r;
    }

    [MethodImpl(MethodImplOptions.NoInlining)]
    private static PyInt FloorDivSmallBig(PyInt a, long y) => FloorDivBig(a, new BigInteger(y));

    [MethodImpl(MethodImplOptions.NoInlining)]
    private static PyInt FloorDivPairBig(PyInt a, PyInt b) => FloorDivBig(a, b.ToBigInteger());

    [MethodImpl(MethodImplOptions.NoInlining)]
    private static PyInt ModPairBig(PyInt a, PyInt b) => ModBig(a, b.ToBigInteger());

    [MethodImpl(MethodImplOptions.NoInlining)]
    private static PyInt FloorDivSmallPairBig(long x, long y) => FloorDivBig(new PyInt(x), new BigInteger(y));

    [MethodImpl(MethodImplOptions.NoInlining)]
    private static PyInt FloorDivBig(PyInt a, BigInteger y)
    {
        BigInteger x = a.ToBigInteger();
        BigInteger q = BigInteger.DivRem(x, y, out BigInteger r);
        if (r.Sign != 0 && r.Sign != y.Sign) q--;
        return FromBigInteger(q);
    }

    [MethodImpl(MethodImplOptions.NoInlining)]
    private static PyInt ModBig(PyInt a, BigInteger y)
    {
        BigInteger x = a.ToBigInteger();
        BigInteger r = x % y;
        if (r.Sign != 0 && r.Sign != y.Sign) r += y;
        return FromBigInteger(r);
    }

    [MethodImpl(MethodImplOptions.NoInlining)]
    private static long ModSmallSlow(PyInt a, long y)
    {
        BigInteger by = new BigInteger(y);
        BigInteger r = a.ToBigInteger() % by;
        if (r.Sign != 0 && r.Sign != by.Sign) r += by;
        return (long)r;
    }

    [MethodImpl(MethodImplOptions.NoInlining)]
    private static PyInt SubSlow(PyInt a, PyInt b) =>
        FromBigInteger(a.ToBigInteger() - b.ToBigInteger());

    [MethodImpl(MethodImplOptions.NoInlining)]
    private static PyInt MulSlow(PyInt a, PyInt b) =>
        FromBigInteger(a.ToBigInteger() * b.ToBigInteger());

    [MethodImpl(MethodImplOptions.NoInlining)]
    private static PyInt NegSlow(PyInt a) =>
        FromBigInteger(-a.ToBigInteger());

    [MethodImpl(MethodImplOptions.NoInlining)]
    private static PyInt InvertSlow(PyInt a) =>
        FromBigInteger(~a.ToBigInteger());

    [MethodImpl(MethodImplOptions.NoInlining)]
    private static PyInt BitAndSlow(PyInt a, PyInt b) =>
        FromBigInteger(a.ToBigInteger() & b.ToBigInteger());

    [MethodImpl(MethodImplOptions.NoInlining)]
    private static PyInt BitOrSlow(PyInt a, PyInt b) =>
        FromBigInteger(a.ToBigInteger() | b.ToBigInteger());

    [MethodImpl(MethodImplOptions.NoInlining)]
    private static PyInt BitXorSlow(PyInt a, PyInt b) =>
        FromBigInteger(a.ToBigInteger() ^ b.ToBigInteger());

    [MethodImpl(MethodImplOptions.NoInlining)]
    private static bool EqSlow(PyInt a, PyInt b) =>
        a.big is not null && b.big is not null && ((BigInteger)a.big).Equals((BigInteger)b.big);

    [MethodImpl(MethodImplOptions.NoInlining)]
    private static int CompareSlow(PyInt a, PyInt b) =>
        a.ToBigInteger().CompareTo(b.ToBigInteger());

    [MethodImpl(MethodImplOptions.NoInlining)]
    private static bool EqualsOther(PyInt a, object obj) =>
        obj is BigInteger bi && a.ToBigInteger().Equals(bi);

    [MethodImpl(MethodImplOptions.NoInlining)]
    private int GetHashCodeSlow() => ((BigInteger)big!).GetHashCode();

    [MethodImpl(MethodImplOptions.NoInlining)]
    private string ToStringSlow() => ((BigInteger)big!).ToString(CultureInfo.InvariantCulture);
}
