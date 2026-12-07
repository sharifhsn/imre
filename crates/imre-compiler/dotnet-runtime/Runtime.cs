using System.Text;
using System.Collections;
using System.Globalization;
using System.Numerics;
using System.Runtime.CompilerServices;

namespace Imre.Managed;

// Fixed graph methods use boxed PyInt, bool, string, lists, records and null for None.
// A Failure is a separate result channel. An ExceptionValue can also be used as a Python value.
public sealed record ExceptionValue(string Kind, string Message, object? Cause = null, bool Suppressed = false);
public sealed record Failure(ExceptionValue Error);

public static partial class Runtime
{
    public static object? None() => null;
    public static object Text(string value) => value;
    public static object Integer(string value) => PyInt.Parse(value);
#if IMRE_HAS_BYTES
    public static object EmptyBytes() => Array.Empty<byte>();
    public static object BytesFromBase64(string encoded) => Convert.FromBase64String(encoded);
#endif
    // Keep the boxed ABI while sharing Python's two boolean values lazily without a Runtime .cctor.
    private static class BoolBoxes
    {
        internal static readonly object True = true;
        internal static readonly object False = false;
    }
#if IMRE_HAS_DEOPT
    // Sentinel returned by speculative Int64 fast-path clones when a 64-bit overflow or big-int requires fallback.
    public static readonly object DeoptSentinel = new object();
#endif
    public static object Boolean(bool value) => value ? BoolBoxes.True : BoolBoxes.False;
#if IMRE_HAS_INSTANCE
    public static object RecordLayout(string className, string fields) =>
        new RecordShape(className, fields.Length == 0 ? Array.Empty<string>() : fields.Split('\0'));
    public static object RecordWithLayout(object layout) => new IndexedInstance((RecordShape)layout);
    public static object? FieldAt(object record, object layout, int slot)
    {
        var shape = (RecordShape)layout;
        if (record is IndexedInstance indexed && ReferenceEquals(indexed.Shape, shape) && indexed.Indexed is { } values)
        {
            object? value = values[slot];
            if (!ReferenceEquals(value, IndexedInstance.Unset))
                return value;
            throw new KeyNotFoundException(shape.Names[slot]);
        }
        return ((Instance)record).Fields[shape.Names[slot]];
    }
    public static object? SetFieldAt(object record, object layout, int slot, object? value)
    {
        var shape = (RecordShape)layout;
        if (record is IndexedInstance indexed && ReferenceEquals(indexed.Shape, shape) && indexed.Indexed is { } values)
            values[slot] = value;
        else
            ((Instance)record).Fields[shape.Names[slot]] = value;
        return null;
    }
    public static object Record(string name) => new NamedInstance(name);
    public static object? Field(object record, object name) => ((Instance)record).Fields[(string)name];
    public static object? SetField(object record, object name, object? value)
    {
        ((Instance)record).Fields[(string)name] = value;
        return null;
    }
#endif
    public static object NewList() => new List<object?>();
    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static List<object?> ListNew() => new();
    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static List<object?> ListWithCapacity(int capacity) => new(capacity);
    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static long ListLength(List<object?> list) => list.Count;
    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static bool ListToBool(List<object?> list) => list.Count != 0;
    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static void ListAppend(List<object?> list, object? item) => list.Add(item);
    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static void ListExtend(List<object?> dst, List<object?> src) => dst.AddRange(src);
    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static object? ListGetInBounds(List<object?> list, long index) => list[(int)index];
    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static object? ListGetInBoundsPyInt(List<object?> list, PyInt index) => list[(int)PyInt.ToInt64(index)];
    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static object? ListGetSmallAt(List<object?> list, long idx)
    {
        int count = list.Count;
        if (idx < 0) idx += count;
        if ((ulong)idx >= (ulong)count)
            return Fail("IndexError", "list index out of range");
        return list[(int)idx];
    }
    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static object? ListGetAt(List<object?> list, PyInt idx) =>
        idx.TryGetInt64(out long smallIdx)
            ? ListGetSmallAt(list, smallIdx)
            : Fail("IndexError", "list index out of range");
    // Typed record lists (`__imre_list_N`) resolve indexes here and keep their own storage.
    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static int ResolveListIndex(long idx, int count)
    {
        if (idx < 0) idx += count;
        return (ulong)idx < (ulong)count ? (int)idx : -1;
    }
    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static int ResolveListIndexPyInt(PyInt idx, int count) =>
        idx.TryGetInt64(out long smallIdx) ? ResolveListIndex(smallIdx, count) : -1;
    [MethodImpl(MethodImplOptions.NoInlining)]
    public static object ListIndexOutOfRange() => Fail("IndexError", "list index out of range");
    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static object? ListSetSmallItem(List<object?> list, long idx, object? value)
    {
        int count = list.Count;
        if (idx < 0) idx += count;
        if ((ulong)idx >= (ulong)count)
            return Fail("IndexError", "list assignment index out of range");
        list[(int)idx] = value;
        return null;
    }
    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static object? ListSetAtItem(List<object?> list, PyInt idx, object? value) =>
        idx.TryGetInt64(out long smallIdx)
            ? ListSetSmallItem(list, smallIdx, value)
            : Fail("IndexError", "list assignment index out of range");
    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static object? ListPop(List<object?> list)
    {
        if (list.Count == 0) return Fail("IndexError", "pop from empty list");
        int last = list.Count - 1;
        object? item = list[last];
        list.RemoveAt(last);
        return item;
    }
#if IMRE_HAS_BYTES
    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static long BytesLength(object bytes) => ((byte[])bytes).Length;
    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static long BytesGetInBounds(object bytes, long index) => ((byte[])bytes)[(int)index];
    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static int BytesGetSmallAt(object bytes, long idx)
    {
        byte[] arr = (byte[])bytes;
        int len = arr.Length;
        if (idx < 0) idx += len;
        return (ulong)idx < (ulong)len ? arr[(int)idx] : -1;
    }
    [MethodImpl(MethodImplOptions.NoInlining)]
    public static object BytesIndexOutOfRange() => Fail("IndexError", "index out of range");
#endif
    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static long StrLength(string text) =>
        Ascii.IsValid(text) ? text.Length : StrLengthUnicode(text);
    [MethodImpl(MethodImplOptions.NoInlining)]
    private static long StrLengthUnicode(string text)
    {
        long count = 0;
        foreach (var _ in text.EnumerateRunes())
            count++;
        return count;
    }
    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static bool StrToBool(string text) => text.Length != 0;
    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static bool StrEq(string a, string b) => string.Equals(a, b, StringComparison.Ordinal);
    public static object? Append(object list, object? item)
    {
        if (list is List<object?> concrete)
            concrete.Add(item);
#if IMRE_HAS_INTLIST
        else if (list is PyIntList intList)
            PyIntList.AppendPyInt(intList, PyInt.FromObject(item!));
#endif
        else
            ((IList)list).Add(item);
        return null;
    }
    public static object? Pop(object list)
    {
        if (list is List<object?> concrete)
        {
            if (concrete.Count == 0) return Fail("IndexError", "pop from empty list");
            int last = concrete.Count - 1;
            object? item = concrete[last];
            concrete.RemoveAt(last);
            return item;
        }
#if IMRE_HAS_INTLIST
        if (list is PyIntList intList)
            return intList.PopBoxed();
#endif
        var ilist = (IList)list;
        if (ilist.Count == 0) return Fail("IndexError", "pop from empty list");
        int idx = ilist.Count - 1;
        object? value = ilist[idx];
        ilist.RemoveAt(idx);
        return value;
    }
    public static object? PopAt(object list, object index)
    {
        PyInt pi = PyInt.FromObject(index);
        if (!pi.TryGetInt64(out long idx))
            return Fail("IndexError", "pop index out of range");
        var ilist = (IList)list;
        int count = ilist.Count;
        if (idx < 0) idx += count;
        if ((ulong)idx >= (ulong)count)
            return Fail("IndexError", "pop index out of range");
        object? value = ilist[(int)idx];
        ilist.RemoveAt((int)idx);
        return value;
    }
    public static object? SetSmallItem(object receiver, long idx, object? value)
    {
        if (receiver is List<object?> concrete)
        {
            int count = concrete.Count;
            if (idx < 0) idx += count;
            if ((ulong)idx >= (ulong)count)
                return Fail("IndexError", "list assignment index out of range");
            concrete[(int)idx] = value;
            return null;
        }
        return SetSmallItemSlow(receiver, idx, value);
    }
    [MethodImpl(MethodImplOptions.NoInlining)]
    private static object? SetSmallItemSlow(object receiver, long idx, object? value) =>
        SetItem(receiver, PyInt.Box(idx), value);
    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static object? SetAtItem(object receiver, PyInt key, object? value) =>
        key.TryGetInt64(out long idx)
            ? SetSmallItem(receiver, idx, value)
            : SetItem(receiver, PyInt.Box(key), value);
    public static object? SetItem(object receiver, object key, object? value)
    {
        if (receiver is List<object?> concrete)
        {
            PyInt pi = PyInt.FromObject(key);
            if (!pi.TryGetInt64(out long idx))
                return Fail("IndexError", "list assignment index out of range");
            int count = concrete.Count;
            if (idx < 0) idx += count;
            if ((ulong)idx >= (ulong)count)
                return Fail("IndexError", "list assignment index out of range");
            concrete[(int)idx] = value;
            return null;
        }
#if IMRE_HAS_STRINTMAP
        if (receiver is StrIntMap sim)
        {
            sim.SetBoxed(key, value);
            return null;
        }
#endif
#if IMRE_HAS_PYDICT
        if (receiver is PyDict pyDict)
        {
            pyDict.Set(key, value);
            return null;
        }
#endif
        if (receiver is IDictionary dict)
        {
            dict[key] = value;
            return null;
        }
        var ilist = (IList)receiver;
        PyInt lpi = PyInt.FromObject(key);
        if (!lpi.TryGetInt64(out long lidx))
            return Fail("IndexError", "list assignment index out of range");
        int lcount = ilist.Count;
        if (lidx < 0) lidx += lcount;
        if ((ulong)lidx >= (ulong)lcount)
            return Fail("IndexError", "list assignment index out of range");
        ilist[(int)lidx] = value;
        return null;
    }
    public static object Repeat(object item, object times)
    {
        PyInt count = PyInt.FromObject(times);
        if (!count.TryGetInt64(out long n))
            return count.IsPositive ? Fail("OverflowError", "cannot fit 'int' into an index-sized integer") : new List<object?>();
        if (n <= 0) return new List<object?>();
        if (n > int.MaxValue) return Fail("OverflowError", "cannot fit 'int' into an index-sized integer");
        int len = (int)n;
        var result = new List<object?>(len);
        for (int i = 0; i < len; i++)
            result.Add(item);
        return result;
    }

    public static bool IsFailure(object? value) => value is Failure;
    public static object Exception(object kind, object message) => new ExceptionValue((string)kind,(string)message);
    public static object Raise(object error, object? cause) => new Failure((ExceptionValue)error);
    public static object RaiseFrom(object error, object? cause) => new Failure(((ExceptionValue)error) with { Cause = cause, Suppressed = true });
    public static object? Cause(object error) => ((ExceptionValue)error).Cause;
    public static bool SuppressedValue(object error) => ((ExceptionValue)error).Suppressed;
    public static object Suppressed(object error) => Boolean(SuppressedValue(error));
    public static bool IsExceptionValue(object? error, object kind) => error is ExceptionValue && Matches(error, kind);
    public static object IsException(object? error, object kind) => Boolean(IsExceptionValue(error, kind));
    public static bool IsStrValue(object? value) => value is string;
    public static bool IsBytesValue(object? value) =>
#if IMRE_HAS_BYTES
        value is byte[];
#else
        false;
#endif
    public static bool IsByteArrayValue(object? value) =>
#if IMRE_HAS_BYTEARRAY
        value is PyByteArray;
#else
        false;
#endif
    public static bool IsIntValue(object? value) =>
        value is PyInt or bool || (value is ValueType && IsBigIntegerSlow(value));
    [MethodImpl(MethodImplOptions.NoInlining)]
    private static bool IsBigIntegerSlow(object value) => value is BigInteger;
    public static bool IsBoolValue(object? value) => value is bool;
    public static bool IsNoneValue(object? value) => value is null;
    public static bool IsListValue(object? value) =>
#if IMRE_HAS_INTLIST
        value is List<object?> or PyIntList;
#else
        value is List<object?>;
#endif
    public static bool IsDictValue(object? value) =>
#if IMRE_HAS_STRINTMAP
        value is StrIntMap ||
#endif
#if IMRE_HAS_PYDICT
        value is PyDict ||
#endif
        value is IDictionary;
    public static bool IsSetValue(object? value) =>
#if IMRE_HAS_PYSET
        value is PySet;
#else
        false;
#endif
    public static object Reraise(object error) => new Failure((ExceptionValue)error);
    public static object ErrorOf(object failure) => ((Failure)failure).Error;
    public static bool Matches(object error, object kind)
    {
        string actual = ((ExceptionValue)error).Kind;
        string expected = (string)kind;
        if (actual == expected) return true;
        return expected switch
        {
            "BaseException" => true,
            "Exception" => actual is not ("BaseException" or "BaseExceptionGroup" or "SystemExit" or "GeneratorExit" or "KeyboardInterrupt" or "CancelledError"),
            "BaseExceptionGroup" => actual == "ExceptionGroup",
            "ArithmeticError" => actual is "FloatingPointError" or "ZeroDivisionError" or "OverflowError",
            "LookupError" => actual is "IndexError" or "KeyError" or "IllegalMonthError",
            "IndexError" => actual == "IllegalMonthError",
            "ValueError" => actual is "IllegalMonthError" or "IllegalWeekdayError" or "JSONDecodeError" or "TOMLDecodeError" or "binascii.Error" or "UnicodeError" or "UnicodeDecodeError" or "UnicodeEncodeError" or "UnsupportedOperation",
            "UnicodeError" => actual is "UnicodeDecodeError" or "UnicodeEncodeError",
            "ImportError" => actual is "ModuleNotFoundError" or "PackageNotFoundError",
            "ModuleNotFoundError" => actual == "PackageNotFoundError",
            "NameError" => actual == "UnboundLocalError",
            "SyntaxError" => actual is "IndentationError" or "TabError",
            "IndentationError" => actual == "TabError",
            "RuntimeError" => actual is "NotImplementedError" or "RecursionError" or "PythonFinalizationError",
            "SubprocessError" => actual is "CalledProcessError" or "TimeoutExpired",
            "ShutilError" or "Error" => actual == "SameFileError",
            "ConnectionError" => actual is "BrokenPipeError" or "ConnectionAbortedError" or "ConnectionRefusedError" or "ConnectionResetError",
            "OSError" => actual is "UnsupportedOperation" or "FileNotFoundError" or "BlockingIOError" or "PermissionError" or "IsADirectoryError" or "NotADirectoryError" or "FileExistsError" or "ConnectionError" or "BrokenPipeError" or "ConnectionAbortedError" or "ConnectionRefusedError" or "ConnectionResetError" or "InterruptedError" or "ChildProcessError" or "ProcessLookupError" or "TimeoutError" or "socket.gaierror" or "socket.herror" or "BadGzipFile" or "Error" or "SameFileError" or "SpecialFileError",
            "Warning" => actual is "ResourceWarning" or "RuntimeWarning" or "UserWarning" or "DeprecationWarning" or "PendingDeprecationWarning" or "SyntaxWarning" or "FutureWarning" or "ImportWarning" or "UnicodeWarning" or "BytesWarning" or "EncodingWarning",
            _ => false
        };
    }
    internal static Failure Fail(string kind, string message) => new(new ExceptionValue(kind,message));
    public static bool Truth(object? x) => x switch {
        null => false, bool b => b, PyInt i => i.IsNonZero, string s => s.Length != 0,
#if IMRE_HAS_BYTES
        byte[] bytes => bytes.Length != 0,
#endif
#if IMRE_HAS_STRINTMAP
        StrIntMap sim => sim.Count != 0,
#endif
#if IMRE_HAS_PYDICT
        PyDict dict => dict.Count != 0,
#endif
#if IMRE_HAS_PYSET
        PySet set => set.Count != 0,
#endif
#if IMRE_HAS_BYTEARRAY
        PyByteArray ba => ba.Count != 0,
#endif
#if IMRE_HAS_INTLIST
        PyIntList il => il.Count != 0,
#endif
        ICollection a => a.Count != 0, _ => TruthOther(x)
    };
    [MethodImpl(MethodImplOptions.NoInlining)]
    private static bool TruthOther(object x) => x is BigInteger bi ? !bi.IsZero : true;
    public static object Not(object? x) => Boolean(!Truth(x));
    public static object Neg(object x) => PyInt.Neg(PyInt.FromObject(x));
    public static object Invert(object x) => PyInt.Invert(PyInt.FromObject(x));
    public static object BitAnd(object a, object b) => PyInt.BitAnd(PyInt.FromObject(a), PyInt.FromObject(b));
    public static object BitOr(object a, object b) => PyInt.BitOr(PyInt.FromObject(a), PyInt.FromObject(b));
    public static object BitXor(object a, object b) => PyInt.BitXor(PyInt.FromObject(a), PyInt.FromObject(b));
    public static object LeftShift(object a, object b) => LeftShiftInt(PyInt.FromObject(a), PyInt.FromObject(b));
    public static object RightShift(object a, object b) => RightShiftInt(PyInt.FromObject(a), PyInt.FromObject(b));
    public static object LeftShiftInt(PyInt a, PyInt b)
    {
        if (a.TryGetInt64(out long x) && b.TryGetInt64(out long shift))
        {
            if (shift < 0) return Fail("ValueError", "negative shift count");
            if (shift == 0 || x == 0) return PyInt.Box(x);
            if (shift < 64)
            {
                long shifted = x << (int)shift;
                if ((shifted >> (int)shift) == x)
                    return PyInt.Box(shifted);
            }
            if (shift > int.MaxValue)
                return Fail("OverflowError", "Python int too large to convert to C ssize_t");
            return LeftShiftSlow(a, b);
        }
        return LeftShiftSlow(a, b);
    }
    [MethodImpl(MethodImplOptions.NoInlining)]
    private static object LeftShiftSlow(PyInt a, PyInt b)
    {
        BigInteger shift = b.ToBigInteger();
        if (shift.Sign < 0) return Fail("ValueError", "negative shift count");
        if (a.IsZero || shift.IsZero) return a;
        if (shift > int.MaxValue)
            return Fail("OverflowError", "Python int too large to convert to C ssize_t");
        return PyInt.FromBigInteger(a.ToBigInteger() << (int)shift);
    }
    public static object RightShiftInt(PyInt a, PyInt b)
    {
        if (a.TryGetInt64(out long x) && b.TryGetInt64(out long shift))
        {
            if (shift < 0) return Fail("ValueError", "negative shift count");
            if (shift >= 64) return PyInt.Box(x < 0 ? -1L : 0L);
            return PyInt.Box(x >> (int)shift);
        }
        return RightShiftSlow(a, b);
    }
    [MethodImpl(MethodImplOptions.NoInlining)]
    private static object RightShiftSlow(PyInt a, PyInt b)
    {
        BigInteger shift = b.ToBigInteger();
        if (shift.Sign < 0) return Fail("ValueError", "negative shift count");
        BigInteger x = a.ToBigInteger();
        if (shift > int.MaxValue)
            return PyInt.Box(x.Sign < 0 ? -1L : 0L);
        return PyInt.FromBigInteger(x >> (int)shift);
    }
    public static object Add(object a, object b)
    {
        if (a is string s) return s + (string)b;
#if IMRE_HAS_BYTES
        if (a is byte[] ba)
        {
            var bb = (byte[])b;
            if (ba.Length == 0) return bb;
            if (bb.Length == 0) return ba;
            var combined = new byte[ba.Length + bb.Length];
            Buffer.BlockCopy(ba, 0, combined, 0, ba.Length);
            Buffer.BlockCopy(bb, 0, combined, ba.Length, bb.Length);
            return combined;
        }
#endif
#if IMRE_HAS_INTLIST
        if (a is PyIntList intListA) return PyIntList.Concat(intListA, PyIntList.FromObject(b));
#endif
        return PyInt.Add(PyInt.FromObject(a), PyInt.FromObject(b));
    }
    public static object Sub(object a, object b) => PyInt.Sub(PyInt.FromObject(a), PyInt.FromObject(b));
    public static object Mul(object a, object b)
    {
#if IMRE_HAS_BYTES
        if (a is byte[] ba) return RepeatBytes(ba, PyInt.FromObject(b));
        if (b is byte[] bb) return RepeatBytes(bb, PyInt.FromObject(a));
#endif
#if IMRE_HAS_INTLIST
        if (a is PyIntList ila) return ila.Repeat(PyInt.FromObject(b));
        if (b is PyIntList ilb) return ilb.Repeat(PyInt.FromObject(a));
#endif
        if (a is IList la) return RepeatList(la, PyInt.FromObject(b));
        if (b is IList lb) return RepeatList(lb, PyInt.FromObject(a));
        if (a is string sa) return RepeatString(sa, PyInt.FromObject(b));
        if (b is string sb) return RepeatString(sb, PyInt.FromObject(a));
        return PyInt.Mul(PyInt.FromObject(a), PyInt.FromObject(b));
    }
#if IMRE_HAS_BYTES
    private static object RepeatBytes(byte[] source, PyInt times)
    {
        if (!times.TryGetInt64(out long n))
            return times.IsPositive ? Fail("OverflowError", "cannot fit 'int' into an index-sized integer") : Array.Empty<byte>();
        if (n <= 0 || source.Length == 0) return Array.Empty<byte>();
        if (n == 1) return source;
        if (n > int.MaxValue / source.Length) return Fail("OverflowError", "repeated bytes are too long");
        int total = (int)(source.Length * n);
        var result = new byte[total];
        int offset = 0;
        for (long i = 0; i < n; i++)
        {
            Buffer.BlockCopy(source, 0, result, offset, source.Length);
            offset += source.Length;
        }
        return result;
    }
#endif
    private static object RepeatList(IList source, PyInt times)
    {
        if (!times.TryGetInt64(out long n))
            return times.IsPositive ? Fail("OverflowError", "cannot fit 'int' into an index-sized integer") : new List<object?>();
        if (n <= 0 || source.Count == 0) return new List<object?>();
        if (n > int.MaxValue / source.Count) return Fail("OverflowError", "cannot fit 'int' into an index-sized integer");
        int total = (int)(source.Count * n);
        var result = new List<object?>(total);
        if (source is List<object?> concrete)
        {
            for (long i = 0; i < n; i++)
                result.AddRange(concrete);
        }
        else
        {
            for (long i = 0; i < n; i++)
                for (int j = 0; j < source.Count; j++)
                    result.Add(source[j]);
        }
        return result;
    }
    private static object RepeatString(string source, PyInt times)
    {
        if (!times.TryGetInt64(out long n))
            return times.IsPositive ? Fail("OverflowError", "cannot fit 'int' into an index-sized integer") : string.Empty;
        if (n <= 0 || source.Length == 0) return string.Empty;
        if (n > int.MaxValue / source.Length) return Fail("OverflowError", "cannot fit 'int' into an index-sized integer");
        int total = (int)(source.Length * n);
        var sb = new StringBuilder(total);
        for (long i = 0; i < n; i++)
            sb.Append(source);
        return sb.ToString();
    }
    public static object ZeroDivision() => Fail("ZeroDivisionError", "integer division or modulo by zero");
    public static object RangeZeroStep() => Fail("ValueError", "range() arg 3 must not be zero");
    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static long FloorDivSmallUnchecked(long x, long y)
    {
        long q = x / y;
        long r = x % y;
        return (r != 0 && (r ^ y) < 0) ? q - 1 : q;
    }
    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static long ModSmallUnchecked(long x, long y)
    {
        long r = x % y;
        return (r != 0 && (r ^ y) < 0) ? r + y : r;
    }
    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static long ModSmallSafe(long x, long y)
    {
        if (y == -1) return 0;
        long r = x % y;
        return (r != 0 && (r ^ y) < 0) ? r + y : r;
    }
    public static object FloorDiv(object a, object b) => Divide(PyInt.FromObject(a), PyInt.FromObject(b), false);
    public static object Mod(object a, object b) => Divide(PyInt.FromObject(a), PyInt.FromObject(b), true);
    public static object FloorDivInt(PyInt a, PyInt b) => Divide(a, b, false);
    public static object ModInt(PyInt a, PyInt b) => Divide(a, b, true);
    private static object Divide(PyInt a, PyInt b, bool remainder)
    {
        if (b.IsZero) return Fail("ZeroDivisionError", "integer division or modulo by zero");
        if (a.TryGetInt64(out long x) && b.TryGetInt64(out long y) && !(x == long.MinValue && y == -1))
        {
            long q = x / y;
            long r = x % y;
            if (r != 0 && (r ^ y) < 0)
            {
                q--;
                r += y;
            }
            return PyInt.Box(remainder ? r : q);
        }
        return DivideSlow(a, b, remainder);
    }
    [MethodImpl(MethodImplOptions.NoInlining)]
    private static object DivideSlow(PyInt a, PyInt b, bool remainder)
    {
        BigInteger x = a.ToBigInteger();
        BigInteger y = b.ToBigInteger();
        var q = BigInteger.DivRem(x, y, out var r);
        if (r.Sign != 0 && r.Sign != y.Sign) { q--; r += y; }
        return PyInt.FromBigInteger(remainder ? r : q);
    }
    public static bool EqValue(object? a, object? b)
    {
        if (ReferenceEquals(a, b)) return true;
        if (a is null || b is null) return false;
        if (a is PyInt pa)
        {
            if (b is PyInt pb) return PyInt.Eq(pa, pb);
            if (b is bool bb) return PyInt.Eq(pa, new PyInt(bb ? 1L : 0L));
            return false;
        }
        if (a is bool ba)
        {
            if (b is bool bb) return ba == bb;
            if (b is PyInt pb) return PyInt.Eq(new PyInt(ba ? 1L : 0L), pb);
            return false;
        }
#if IMRE_HAS_BYTES
        if (a is byte[] bytesA)
        {
            if (b is byte[] bytesB) return bytesA.AsSpan().SequenceEqual(bytesB);
#if IMRE_HAS_BYTEARRAY
            if (b is PyByteArray baB) return bytesA.AsSpan().SequenceEqual(baB.AsSpan());
#endif
            return false;
        }
#endif
#if IMRE_HAS_BYTEARRAY
        if (a is PyByteArray pbaA)
        {
            if (b is PyByteArray pbaB) return pbaA.AsSpan().SequenceEqual(pbaB.AsSpan());
#if IMRE_HAS_BYTES
            if (b is byte[] bytesB) return pbaA.AsSpan().SequenceEqual(bytesB);
#endif
            return false;
        }
#endif
#if IMRE_HAS_PYSET
        if (a is PySet setA)
            return b is PySet setB && setA.SetEquals(setB);
#endif
#if IMRE_HAS_STRINTMAP
        if (a is StrIntMap simA)
        {
            if (b is StrIntMap simB) return simA.MapEquals(simB);
#if IMRE_HAS_PYDICT
            if (b is PyDict dictB) return simA.DictEquals(dictB);
#endif
            return false;
        }
#endif
#if IMRE_HAS_PYDICT
        if (a is PyDict dictA)
        {
            if (b is PyDict dictB) return dictA.DictEquals(dictB);
#if IMRE_HAS_STRINTMAP
            if (b is StrIntMap simB) return simB.DictEquals(dictA);
#endif
            return false;
        }
#endif
#if IMRE_HAS_INTLIST
        if (a is PyIntList listA)
            return listA.ListEquals(b);
        if (b is PyIntList listB)
            return listB.ListEquals(a);
#endif
        if (a is List<object?> objListA && b is List<object?> objListB)
        {
            if (objListA.Count != objListB.Count) return false;
            for (int i = 0; i < objListA.Count; i++)
            {
                if (!EqValue(objListA[i], objListB[i])) return false;
            }
            return true;
        }
        return a.Equals(b);
    }
    public static object Eq(object? a, object? b) => Boolean(EqValue(a, b));
    public static object Ne(object? a, object? b) => Boolean(!EqValue(a, b));
    public static object Lt(object a, object b) => Boolean(PyInt.Lt(PyInt.FromObject(a), PyInt.FromObject(b)));
    public static object Le(object a, object b) => Boolean(PyInt.Le(PyInt.FromObject(a), PyInt.FromObject(b)));
    public static object Gt(object a, object b) => Boolean(PyInt.Gt(PyInt.FromObject(a), PyInt.FromObject(b)));
    public static object Ge(object a, object b) => Boolean(PyInt.Ge(PyInt.FromObject(a), PyInt.FromObject(b)));
    private static int Length(object seq)
    {
#if IMRE_HAS_BYTES
        if (seq is byte[] bytes) return bytes.Length;
#endif
        if (seq is List<object?> list) return list.Count;
        if (seq is string text)
            return Ascii.IsValid(text) ? text.Length : text.EnumerateRunes().Count();
#if IMRE_HAS_STRINTMAP
        if (seq is StrIntMap sim) return sim.Count;
#endif
#if IMRE_HAS_PYDICT
        if (seq is PyDict dict) return dict.Count;
#endif
#if IMRE_HAS_PYSET
        if (seq is PySet set) return set.Count;
#endif
#if IMRE_HAS_BYTEARRAY
        if (seq is PyByteArray ba) return ba.Count;
#endif
#if IMRE_HAS_INTLIST
        if (seq is PyIntList intList) return intList.Count;
#endif
        return ((ICollection)seq).Count;
    }
    public static long LengthValue(object seq) => Length(seq);
    public static object Len(object seq) => PyInt.Box(Length(seq));
    public static object? GetSmallInBounds(object seq, long index)
    {
        if (seq is List<object?> list) return list[(int)index];
#if IMRE_HAS_BYTES
        if (seq is byte[] bytes) return PyInt.Box(bytes[(int)index]);
#endif
#if IMRE_HAS_BYTEARRAY
        if (seq is PyByteArray ba) return PyInt.Box(ba[(int)index]);
#endif
        if (seq is string s) return GetSmallAt(s, index);
#if IMRE_HAS_INTLIST
        if (seq is PyIntList intList) return PyInt.Box(PyIntList.GetSmallInBounds(intList, index));
#endif
        return ((IList)seq)[(int)index];
    }
    public static object? GetInBounds(object seq, PyInt index) =>
        GetSmallInBounds(seq, PyInt.ToInt64(index));
    public static object? Get(object seq, object index) => GetAt(seq, PyInt.FromObject(index));
    public static object? GetSmallAt(object seq, long idx)
    {
        if (seq is List<object?> concrete)
        {
            int listCount = concrete.Count;
            if (idx < 0) idx += listCount;
            if ((ulong)idx >= (ulong)listCount)
                return Fail("IndexError", "list index out of range");
            return concrete[(int)idx];
        }
#if IMRE_HAS_BYTES
        if (seq is byte[] bytes)
        {
            int len = bytes.Length;
            if (idx < 0) idx += len;
            if ((ulong)idx >= (ulong)len)
                return Fail("IndexError", "index out of range");
            return PyInt.Box(bytes[(int)idx]);
        }
#endif
        if (seq is string s)
        {
            if (Ascii.IsValid(s))
            {
                int len = s.Length;
                if (idx < 0) idx += len;
                if ((ulong)idx >= (ulong)len)
                    return Fail("IndexError", "string index out of range");
                return AsciiCharString(s[(int)idx]);
            }
            return GetRuneAt(s, idx);
        }
#if IMRE_HAS_BYTEARRAY
        if (seq is PyByteArray ba)
        {
            int len = ba.Count;
            if (idx < 0) idx += len;
            if ((ulong)idx >= (ulong)len)
                return Fail("IndexError", "bytearray index out of range");
            return PyInt.Box(ba[(int)idx]);
        }
#endif
#if IMRE_HAS_INTLIST
        if (seq is PyIntList intList)
            return intList.GetBoxedAt(idx);
#endif
        var list = (IList)seq;
        int count = list.Count;
        if (idx < 0) idx += count;
        if ((ulong)idx >= (ulong)count)
            return Fail("IndexError", "list index out of range");
        return list[(int)idx];
    }
    public static object? GetAt(object seq, PyInt i) =>
        i.TryGetInt64(out long idx)
            ? GetSmallAt(seq, idx)
            : Fail("IndexError", seq switch
            {
                string => "string index out of range",
#if IMRE_HAS_BYTES
                byte[] => "index out of range",
#endif
#if IMRE_HAS_BYTEARRAY
                PyByteArray => "bytearray index out of range",
#endif
                _ => "list index out of range"
            });
    [MethodImpl(MethodImplOptions.NoInlining)]
    private static object? GetRuneAt(string s, long idx)
    {
        int length = 0;
        foreach (var _ in s.EnumerateRunes())
            length++;
        if (idx < 0) idx += length;
        if ((ulong)idx >= (ulong)length)
            return Fail("IndexError", "string index out of range");
        int target = (int)idx;
        int pos = 0;
        foreach (var rune in s.EnumerateRunes())
        {
            if (pos++ == target)
                return rune.ToString();
        }
        return Fail("IndexError", "string index out of range");
    }
}
