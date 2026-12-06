using System.Collections;
using System.Globalization;
using System.Numerics;
using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using System.Text;

namespace Imre.Managed;

public sealed class PyByteArray : ICollection, IEnumerable
{
    private readonly List<byte> data = new();

    public int Count => data.Count;
    public bool IsSynchronized => false;
    public object SyncRoot => ((ICollection)data).SyncRoot;
    public byte this[int index] { get => data[index]; set => data[index] = value; }
    public ReadOnlySpan<byte> AsSpan() => CollectionsMarshal.AsSpan(data);
    public void Add(byte value) => data.Add(value);
    public void AddRange(ReadOnlySpan<byte> bytes) => data.AddRange(bytes);
    public void ExtendSelf()
    {
        int len = data.Count;
        if (len == 0) return;
        data.EnsureCapacity(checked(len * 2));
        for (int i = 0; i < len; i++)
            data.Add(data[i]);
    }
    public void Reverse() => data.Reverse();
    public byte[] ToArray() => data.ToArray();
    public void CopyTo(Array array, int index) => ((ICollection)data).CopyTo(array, index);
    public IEnumerator GetEnumerator() => data.GetEnumerator();
}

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

public static partial class Runtime
{
    private static readonly string[] AsciiChars = CreateAsciiChars();
    internal static readonly object StopSentinel = new();
    private const int DefaultIntMaxStrDigits = 4300;

    private static string[] CreateAsciiChars()
    {
        var chars = new string[128];
        for (int i = 0; i < 128; i++)
            chars[i] = ((char)i).ToString();
        return chars;
    }

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    internal static string AsciiCharString(char ch) => AsciiChars[ch];
    public static object ToBool(object? value) => Boolean(Truth(value));
    public static object IsNone(object? value) => Boolean(value == null);
    public static object IsPresent(object? value) => Boolean(value != null);
    public static string StringifyInt64(long value) => PyInt.FormatInt64(value);
    public static object Stringify(object? value) => value switch {
        null => "None", bool flag => flag ? "True" : "False", string text => text,
        PyInt number => number.ToString(),
        ExceptionValue e => e.Message, _ => StringifyOther(value)
    };
    [MethodImpl(MethodImplOptions.NoInlining)]
    private static string StringifyOther(object value) => value is BigInteger bi
        ? bi.ToString(CultureInfo.InvariantCulture)
        : throw new ArgumentException("unsupported text conversion");
    public static object ToInt(object value)
    {
        if (value is string text)
        {
            int len = text.Length;
            if (len > 0 && len <= 18)
            {
                int i = 0;
                bool negative = false;
                char first = text[0];
                if (first == '-') { negative = true; i = 1; }
                else if (first == '+') { i = 1; }
                if (i < len)
                {
                    long acc = 0;
                    bool clean = true;
                    for (; i < len; i++)
                    {
                        uint d = (uint)(text[i] - '0');
                        if (d > 9) { clean = false; break; }
                        acc = acc * 10 + d;
                    }
                    if (clean)
                        return PyInt.Box(negative ? -acc : acc);
                }
            }
            return ParseIntSlow(text);
        }
        if (value is PyInt) return value;
        if (value is bool flag) return PyInt.Box(flag ? 1L : 0L);
        return PyInt.FromObject(value);
    }
    [MethodImpl(MethodImplOptions.NoInlining)]
    private static object ParseIntSlow(string text)
    {
        int nul = text.IndexOf('\0');
        ReadOnlySpan<char> span = nul >= 0 ? text.AsSpan(0, nul) : text.AsSpan();
        int start = 0, end = span.Length;
        while (start < end && IsSplitSpace(span[start])) start++;
        while (end > start && IsSplitSpace(span[end - 1])) end--;
        span = span[start..end];
        if (span.IsEmpty)
            return Fail("ValueError", $"invalid literal for int() with base 10: {Repr(text)}");

        bool negative = false;
        if (span[0] == '-')
        {
            negative = true;
            span = span[1..];
        }
        else if (span[0] == '+')
        {
            span = span[1..];
        }
        if (span.IsEmpty)
            return Fail("ValueError", $"invalid literal for int() with base 10: {Repr(text)}");

        var digits = new StringBuilder(span.Length + 1);
        if (negative)
            digits.Append('-');
        int digitCount = 0;
        bool prevDigit = false;
        int pos = 0;
        while (pos < span.Length)
        {
            char ch = span[pos];
            if (ch is >= '0' and <= '9')
            {
                digits.Append(ch);
                digitCount++;
                prevDigit = true;
                pos++;
            }
            else if (ch == '_')
            {
                if (!prevDigit)
                    return Fail("ValueError", $"invalid literal for int() with base 10: {Repr(text)}");
                prevDigit = false;
                pos++;
            }
            else if (ch < 128)
            {
                return Fail("ValueError", $"invalid literal for int() with base 10: {Repr(text)}");
            }
            else
            {
                if (Rune.DecodeFromUtf16(span[pos..], out Rune rune, out int consumed) != System.Buffers.OperationStatus.Done
                    || Rune.GetUnicodeCategory(rune) != UnicodeCategory.DecimalDigitNumber)
                    return Fail("ValueError", $"invalid literal for int() with base 10: {Repr(text)}");
                int d = (int)Rune.GetNumericValue(rune);
                digits.Append((char)('0' + d));
                digitCount++;
                prevDigit = true;
                pos += consumed;
            }
        }
        if (!prevDigit || digitCount == 0)
            return Fail("ValueError", $"invalid literal for int() with base 10: {Repr(text)}");
        if (digitCount > DefaultIntMaxStrDigits)
            return Fail("ValueError", $"Exceeds the limit ({DefaultIntMaxStrDigits} digits) for integer string conversion: value has {digitCount} digits; use sys.set_int_max_str_digits() to increase the limit");
        if (nul >= 0)
            return Fail("ValueError", $"invalid literal for int() with base 10: {Repr(text)}");

        string normalized = digits.ToString();
        if (long.TryParse(normalized, NumberStyles.AllowLeadingSign, CultureInfo.InvariantCulture, out long small))
            return PyInt.Box(small);
        if (BigInteger.TryParse(normalized, NumberStyles.AllowLeadingSign, CultureInfo.InvariantCulture, out var integer))
            return PyInt.Box(PyInt.FromBigInteger(integer));
        return Fail("ValueError", $"invalid literal for int() with base 10: {Repr(text)}");
    }
    public static object DigitList(object value)
    {
        var list = new List<object?>();
        foreach (var ch in ((string)value).EnumerateRunes()) {
            if (Rune.GetUnicodeCategory(ch) != UnicodeCategory.DecimalDigitNumber)
                return Fail("ValueError",$"invalid literal for int() with base 10: {Repr(ch.ToString())}");
            list.Add(new PyInt((int)Rune.GetNumericValue(ch)));
        }
        return list;
    }
    private static string Repr(string text)
    {
        char quote = text.Contains('\'') && !text.Contains('"') ? '"' : '\'';
        var result = new StringBuilder().Append(quote);
        foreach (var r in text.EnumerateRunes()) {
            string escaped = r.Value switch {
                9 => "\\t", 10 => "\\n", 13 => "\\r", 92 => "\\\\", 32 => " ",
                _ when r.Value == quote => "\\" + quote,
                _ when Rune.GetUnicodeCategory(r) is UnicodeCategory.Control or UnicodeCategory.Format or
                     UnicodeCategory.PrivateUse or UnicodeCategory.OtherNotAssigned or UnicodeCategory.SpaceSeparator
                     or UnicodeCategory.LineSeparator or UnicodeCategory.ParagraphSeparator =>
                    r.Value < 256 ? $"\\x{r.Value:x2}" : r.Value < 65536 ? $"\\u{r.Value:x4}" : $"\\U{r.Value:x8}",
                _ => r.ToString()
            };
            result.Append(escaped);
        }
        return result.Append(quote).ToString();
    }
    public static object RangeContains(object cursor, object stop, object step)
    {
        PyInt s = PyInt.FromObject(step);
        if (s.IsZero) return Fail("ValueError", "range() arg 3 must not be zero");
        PyInt c = PyInt.FromObject(cursor);
        PyInt lim = PyInt.FromObject(stop);
        return Boolean(s.IsPositive ? PyInt.Lt(c, lim) : PyInt.Gt(c, lim));
    }
    public static object Slice(object source, object? start, object? stop, object? step)
    {
        if (source is string ascii && stop is null && step is null
            && start is PyInt offset && offset.TryGetInt64(out long off) && off >= 0 && Ascii.IsValid(ascii))
            return off >= ascii.Length ? string.Empty : ascii[(int)off..];

        return SliceSlow(source, start, stop, step);
    }
    [MethodImpl(MethodImplOptions.NoInlining)]
    private static object SliceSlow(object source, object? start, object? stop, object? step)
    {
        var chars = (source as string)?.EnumerateRunes().ToArray();
        int length = chars?.Length ?? ((IList)source).Count;
        BigInteger stride = step is null ? BigInteger.One : PyInt.FromObject(step).ToBigInteger();
        if (stride.IsZero) return Fail("ValueError", "slice step cannot be zero");
        bool reverse = stride.Sign < 0;
        BigInteger Bound(object? v, int fallback) {
            if (v is null) return fallback;
            BigInteger i = PyInt.FromObject(v).ToBigInteger();
            if (i.Sign < 0) i += length;
            return BigInteger.Clamp(i, reverse ? -1 : 0, reverse ? length - 1 : length);
        }
        BigInteger first = Bound(start, reverse ? length - 1 : 0), last = Bound(stop, reverse ? -1 : length);
        var text = new StringBuilder();
        var list = new List<object?>();
        for (BigInteger i = first; reverse ? i > last : i < last; i += stride) {
            if (chars != null) text.Append(chars[(int)i]); else list.Add(((IList)source)[(int)i]);
        }
        return chars != null ? text.ToString() : list;
    }
    public static object SliceSum(object source, object? start, object? stop, object? step) {
        var result = Slice(source, start, stop, step);
        if (result is Failure) return result;
        var list = (IList)result;
        PyInt total = default;
        for (int i = 0; i < list.Count; i++)
            total = PyInt.Add(total, PyInt.FromObject(list[i]!));
        return total;
    }
    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static string Concat2(object a, object b) => string.Concat((string)a, (string)b);
    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static string Concat3(object a, object b, object c) => string.Concat((string)a, (string)b, (string)c);
    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static string Concat4(object a, object b, object c, object d) => string.Concat((string)a, (string)b, (string)c, (string)d);
    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static object NewTextArray(int length) => new string[length];
    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static void SetTextItem(object array, int index, object value) => ((string[])array)[index] = (string)value;
    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static string ConcatArray(object values) => string.Concat((string[])values);
    public static object JoinText(object values)
    {
        if (values is List<object?> list)
        {
            ReadOnlySpan<object?> items = CollectionsMarshal.AsSpan(list);
            var arr = new string[items.Length];
            for (int i = 0; i < items.Length; i++)
                arr[i] = (string)items[i]!;
            return string.Concat(arr);
        }
        var ilist = (IList)values;
        var parts = new string[ilist.Count];
        for (int i = 0; i < parts.Length; i++)
            parts[i] = (string)ilist[i]!;
        return string.Concat(parts);
    }
    public static bool StartsWithValue(object text, object prefix) => ((string)text).StartsWith((string)prefix, StringComparison.Ordinal);
    public static object StartsWith(object text, object prefix) => Boolean(StartsWithValue(text, prefix));
    public static object RStripDefault(object text) => StripText((string)text, null, left: false, right: true);
    public static object RStrip(object text, object? chars) => StripText((string)text, (string?)chars, left: false, right: true);
    public static object Strip(object text, object? chars, int mode) =>
        StripText((string)text, (string?)chars, left: mode != 2, right: mode != 1);
    private static string StripText(string input, string? chars, bool left, bool right)
    {
        if (input.Length == 0) return input;
        if (chars is null)
        {
            int start = 0, end = input.Length;
            if (left)
                while (start < end && IsSplitSpace(input[start])) start++;
            if (right)
                while (end > start && IsSplitSpace(input[end - 1])) end--;
            return start == 0 && end == input.Length ? input : input[start..end];
        }
        if (chars.Length == 0) return input;
        if (chars.Length == 1 && !char.IsSurrogate(chars[0]))
        {
            char target = chars[0];
            int start = 0, end = input.Length;
            if (left)
                while (start < end && input[start] == target) start++;
            if (right)
                while (end > start && input[end - 1] == target) end--;
            return start == 0 && end == input.Length ? input : input[start..end];
        }
        return StripTextUnicode(input, chars, left, right);
    }
    [MethodImpl(MethodImplOptions.NoInlining)]
    private static string StripTextUnicode(string input, string chars, bool left, bool right)
    {
        var remove = new HashSet<Rune>();
        foreach (Rune r in chars.EnumerateRunes())
            remove.Add(r);
        int start = 0, end = input.Length;
        if (left)
        {
            while (start < end && Rune.DecodeFromUtf16(input.AsSpan(start, end - start), out Rune r, out int consumed) == System.Buffers.OperationStatus.Done && remove.Contains(r))
                start += consumed;
        }
        if (right)
        {
            while (end > start && Rune.DecodeLastFromUtf16(input.AsSpan(start, end - start), out Rune r, out int consumed) == System.Buffers.OperationStatus.Done && remove.Contains(r))
                end -= consumed;
        }
        return start == 0 && end == input.Length ? input : input[start..end];
    }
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
    public static object Bytes(object value)
    {
        if (value is byte[] bytes) return bytes;
        if (value is PyByteArray ba) return ba.ToArray();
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
    public static object ListExtendBuffer(object _target) => new List<object?>();
    public static object? ListExtendSnapshot(object target, object snapshot)
    {
        if (target is List<object?> dst && snapshot is List<object?> src)
        {
            dst.AddRange(src);
            return null;
        }
        var d = (IList)target;
        foreach (object? item in (IEnumerable)snapshot)
            d.Add(item);
        return null;
    }
    public static object? ListExtendUnhinted(object _target) => null;
    public static object StringIter(object text) => new StringCursor((string)text);
    public static object? NextByte(object iterator)
    {
        int value = NextByteValue(iterator);
        return value < 0 ? null : PyInt.Box(value);
    }
    public static int NextByteValue(object iterator) => ((StringCursor)iterator).NextByte();
    public static object? NextString(object iterator) => ((StringCursor)iterator).NextString();
    public static int NextCodePointValue(object iterator) => ((StringCursor)iterator).NextCodePoint();
    public static object? NextItem(object iterator)
    {
        if (iterator is PyDictIterator dictIter)
            return dictIter.NextKey();
        if (iterator is PySetIterator setIter)
            return setIter.NextKey();
        if (iterator is StringCursor cursor)
            return cursor.NextString() ?? StopSentinel;
        var enumerator = (IEnumerator)iterator;
        return enumerator.MoveNext() ? enumerator.Current : StopSentinel;
    }
    public static bool IsNotStop(object? item) => !ReferenceEquals(item, StopSentinel);
}
