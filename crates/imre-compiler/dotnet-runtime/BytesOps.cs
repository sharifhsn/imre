using System.Collections;
using System.Globalization;
using System.Numerics;
using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using System.Text;

namespace Imre.Managed;

public static partial class Runtime
{
#if IMRE_HAS_BYTEARRAY
    public static object ByteArrayNew() => new PyByteArray();
    public static object? ByteArrayAppend(object target, object value)
    {
        PyInt pi = PyInt.FromObject(value);
        if (!pi.TryGetInt64(out long v) || (ulong)v > 255)
            return Fail("ValueError", "byte must be in range(0, 256)");
        ((PyByteArray)target).Add((byte)v);
        return null;
    }
    public static object? ByteArrayExtend(object target, object source)
    {
        var dst = (PyByteArray)target;
        if (source is byte[] bytes)
        {
            dst.AddRange(bytes);
            return null;
        }
        if (source is PyByteArray other)
        {
            if (ReferenceEquals(dst, other))
                dst.ExtendSelf();
            else
                dst.AddRange(other.AsSpan());
            return null;
        }
#if IMRE_HAS_INTLIST
        if (source is PyIntList intList)
            return intList.ExtendByteArray(dst);
#endif
        foreach (object? item in (IEnumerable)source)
        {
            object? status = ByteArrayAppend(dst, item!);
            if (status is Failure) return status;
        }
        return null;
    }
    public static object? ByteArrayReverse(object target)
    {
        ((PyByteArray)target).Reverse();
        return null;
    }
#endif
#if IMRE_HAS_BYTES
    public static object Bytes(object value)
    {
        if (value is byte[] bytes) return bytes;
#if IMRE_HAS_BYTEARRAY
        if (value is PyByteArray ba) return ba.ToArray();
#endif
#if IMRE_HAS_INTLIST
        if (value is PyIntList intList) return intList.ToBytes();
#endif
        if (value is List<object?> list)
        {
            int len = list.Count;
            if (len == 0) return Array.Empty<byte>();
            byte[] result = new byte[len];
            ReadOnlySpan<object?> src = CollectionsMarshal.AsSpan(list);
            for (int i = 0; i < len; i++)
            {
                if (src[i] is PyInt pi && pi.TryGetInt64(out long v) && (ulong)v <= 255)
                    result[i] = (byte)v;
                else
                    return BytesFromListSlow(src, result, i);
            }
            return result;
        }
        if (value is PyInt count)
        {
            if (!count.TryGetInt64(out long n))
                return count.IsPositive ? Fail("OverflowError", "cannot fit 'int' into an index-sized integer") : Fail("ValueError", "negative count");
            if (n < 0) return Fail("ValueError", "negative count");
            if (n > int.MaxValue) return Fail("OverflowError", "cannot fit 'int' into an index-sized integer");
            return n == 0 ? Array.Empty<byte>() : new byte[(int)n];
        }
        if (value is IList ilist)
        {
            int len = ilist.Count;
            if (len == 0) return Array.Empty<byte>();
            byte[] result = new byte[len];
            for (int i = 0; i < len; i++)
            {
                PyInt pi = PyInt.FromObject(ilist[i]!);
                if (!pi.TryGetInt64(out long v) || (ulong)v > 255)
                    return Fail("ValueError", "bytes must be in range(0, 256)");
                result[i] = (byte)v;
            }
            return result;
        }
        return Fail("TypeError", "cannot convert object to bytes");
    }
    [MethodImpl(MethodImplOptions.NoInlining)]
    private static object BytesFromListSlow(ReadOnlySpan<object?> src, byte[] result, int start)
    {
        for (int i = start; i < src.Length; i++)
        {
            PyInt pi = PyInt.FromObject(src[i]!);
            if (!pi.TryGetInt64(out long v) || (ulong)v > 255)
                return Fail("ValueError", "bytes must be in range(0, 256)");
            result[i] = (byte)v;
        }
        return result;
    }
#endif
#if IMRE_HAS_LIST_EXTEND
    public static object ListExtendBuffer(object target) =>
#if IMRE_HAS_INTLIST
        target is PyIntList ? new PyIntList() : new List<object?>();
#else
        new List<object?>();
#endif
    public static object? ListExtendSnapshot(object target, object snapshot)
    {
        if (target is List<object?> dst && snapshot is List<object?> src)
        {
            dst.AddRange(src);
            return null;
        }
#if IMRE_HAS_INTLIST
        if (target is PyIntList intDst)
        {
            if (snapshot is PyIntList intSrc)
            {
                intDst.AddRange(intSrc);
                return null;
            }
            foreach (object? item in (IEnumerable)snapshot)
                PyIntList.AppendPyInt(intDst, PyInt.FromObject(item!));
            return null;
        }
#endif
        var d = (IList)target;
        foreach (object? item in (IEnumerable)snapshot)
            d.Add(item);
        return null;
    }
    public static object? ListExtendUnhinted(object _target) => null;
#endif
#if IMRE_HAS_STRING_ITER
    public static object StringIter(object text) => new StringCursor((string)text);
    public static object? NextByte(object iterator)
    {
        int value = NextByteValue(iterator);
        return value < 0 ? null : PyInt.Box(value);
    }
    public static int NextByteValue(object iterator) => ((StringCursor)iterator).NextByte();
    public static object? NextString(object iterator) => ((StringCursor)iterator).NextString();
    public static int NextCodePointValue(object iterator) => ((StringCursor)iterator).NextCodePoint();
#endif
#if IMRE_HAS_ITER
    public static object? NextItem(object iterator)
    {
#if IMRE_HAS_STRINTMAP
        if (iterator is StrIntMapIterator simIter)
            return simIter.NextKey();
#endif
#if IMRE_HAS_PYDICT
        if (iterator is PyDictIterator dictIter)
            return dictIter.NextKey();
#endif
#if IMRE_HAS_PYSET
        if (iterator is PySetIterator setIter)
            return setIter.NextKey();
#endif
#if IMRE_HAS_STRING_ITER
        if (iterator is StringCursor cursor)
            return cursor.NextString() ?? StopSentinel;
#endif
        var enumerator = (IEnumerator)iterator;
        return enumerator.MoveNext() ? enumerator.Current : StopSentinel;
    }
    public static bool IsNotStop(object? item) => !ReferenceEquals(item, StopSentinel);
#endif
}

#if IMRE_HAS_STRING_ITER
internal sealed class StringCursor
{
    private readonly string text;
    private int index;
    private byte[]? utf8;
    private int byteIndex;

    public StringCursor(string text) => this.text = text;

    public string? NextString()
    {
        if (index >= text.Length) return null;
        char ch = text[index];
        if (!char.IsSurrogate(ch))
        {
            index++;
            return ch < 128 ? Runtime.AsciiCharString(ch) : char.ToString(ch);
        }
        if (Rune.DecodeFromUtf16(text.AsSpan(index), out Rune rune, out int consumed) == System.Buffers.OperationStatus.Done)
        {
            index += consumed;
            return rune.ToString();
        }
        index++;
        return char.ToString(ch);
    }

    public int NextCodePoint()
    {
        if (index >= text.Length) return -1;
        char ch = text[index];
        if (!char.IsSurrogate(ch))
        {
            index++;
            return ch;
        }
        if (Rune.DecodeFromUtf16(text.AsSpan(index), out Rune rune, out int consumed) == System.Buffers.OperationStatus.Done)
        {
            index += consumed;
            return rune.Value;
        }
        index++;
        return ch;
    }

    public int NextByte()
    {
        utf8 ??= Encoding.UTF8.GetBytes(text);
        return byteIndex < utf8.Length ? utf8[byteIndex++] : -1;
    }
}
#endif
