using System.Collections;
using System.Globalization;
using System.Numerics;
using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using System.Text;

namespace Imre.Managed;

public static partial class Runtime
{
    private static class AsciiCharTable
    {
        internal static readonly string[] Values = Create();

        private static string[] Create()
        {
            var chars = new string[128];
            for (int i = 0; i < 128; i++)
                chars[i] = ((char)i).ToString();
            return chars;
        }
    }

#if IMRE_HAS_ITER
    private static class StopSentinelHolder
    {
        internal static readonly object Value = new();
    }
    internal static object StopSentinel => StopSentinelHolder.Value;
#endif
    private const int DefaultIntMaxStrDigits = 4300;

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    internal static string AsciiCharString(char ch) => AsciiCharTable.Values[ch];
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
        if (nul >= 0)
            return Fail("ValueError", $"invalid literal for int() with base 10: {Repr(text)}");
        if (digitCount > DefaultIntMaxStrDigits)
            return Fail("ValueError", $"Exceeds the limit ({DefaultIntMaxStrDigits} digits) for integer string conversion: value has {digitCount} digits; use sys.set_int_max_str_digits() to increase the limit");

        string normalized = digits.ToString();
        if (long.TryParse(normalized, NumberStyles.AllowLeadingSign, CultureInfo.InvariantCulture, out long small))
            return PyInt.Box(small);
        if (BigInteger.TryParse(normalized, NumberStyles.AllowLeadingSign, CultureInfo.InvariantCulture, out var integer))
            return PyInt.Box(PyInt.FromBigInteger(integer));
        return Fail("ValueError", $"invalid literal for int() with base 10: {Repr(text)}");
    }
#if IMRE_HAS_DIGIT_OPS
    public static long TryDigitSums(object textObj, object tablesObj)
    {
        string text = (string)textObj;
        int len = text.Length;
        if (len == 0)
            return 0;
        if ((((uint)len + 1u) >> 1) > (uint)(int.MaxValue / 255))
            return -1;
        byte[] tables = (byte[])tablesObj;
        ref byte t0 = ref MemoryMarshal.GetArrayDataReference(tables);
        ref byte t1 = ref Unsafe.Add(ref t0, 10);
        ref char chars = ref MemoryMarshal.GetReference(text.AsSpan());
        long sum0 = 0;
        long sum1 = 0;
        int i = 0;
        if ((len & 1) != 0)
        {
            uint first = (uint)(chars - '0');
            if (first > 9)
                return -1;
            sum0 = Unsafe.Add(ref t0, (nint)first);
            i = 1;
        }
        for (; i < len; i += 2)
        {
            uint a = (uint)(Unsafe.Add(ref chars, i) - '0');
            uint b = (uint)(Unsafe.Add(ref chars, i + 1) - '0');
            if (a > 9 || b > 9)
                return -1;
            sum1 += Unsafe.Add(ref t1, (nint)a);
            sum0 += Unsafe.Add(ref t0, (nint)b);
        }
        return (sum1 << 31) | sum0;
    }
#if IMRE_HAS_INTLIST
    public static object DigitList(object value)
    {
        string text = (string)value;
        int len = text.Length;
        if (len == 0)
            return new PyIntList();
        long[] data = new long[len];
        for (int i = 0; i < len; i++)
        {
            uint d = (uint)(text[i] - '0');
            if (d > 9)
                return DigitListSlow(text, data, i);
            data[i] = d;
        }
        return new PyIntList(data, len);
    }
    [MethodImpl(MethodImplOptions.NoInlining)]
    private static object DigitListSlow(string text, long[] prefix, int start)
    {
        char bad = text[start];
        if (bad < 128)
            return Fail("ValueError", $"invalid literal for int() with base 10: {Repr(AsciiCharString(bad))}");
        var list = new PyIntList(text.Length);
        for (int i = 0; i < start; i++)
            PyIntList.AppendInt64(list, prefix[i]);
        foreach (Rune ch in text.AsSpan(start).EnumerateRunes())
        {
            if (Rune.GetUnicodeCategory(ch) != UnicodeCategory.DecimalDigitNumber)
                return Fail("ValueError", $"invalid literal for int() with base 10: {Repr(ch.ToString())}");
            PyIntList.AppendInt64(list, (int)Rune.GetNumericValue(ch));
        }
        return list;
    }
#endif
#endif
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
#if IMRE_HAS_SLICE || IMRE_HAS_INTLIST_SLICE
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
#endif
#if IMRE_HAS_SLICE
    public static object Slice(object source, object? start, object? stop, object? step)
    {
        if (source is string ascii && stop is null && step is null
            && start is PyInt offset && offset.TryGetInt64(out long off) && off >= 0 && Ascii.IsValid(ascii))
            return off >= ascii.Length ? string.Empty : ascii[(int)off..];
#if IMRE_HAS_INTLIST
        if (source is PyIntList intList)
            return intList.SliceObj(start, stop, step);
#endif
        if (source is List<object?> list)
        {
            if (!TryResolveSliceObj(list.Count, start, stop, step, out int first, out int take, out int stride))
                return Fail("ValueError", "slice step cannot be zero");
            return SliceListResolved(list, first, take, stride);
        }
        if (source is string text)
            return SliceStringObj(text, start, stop, step);
#if IMRE_HAS_BYTES
        if (source is byte[] bytes)
        {
            if (!TryResolveSliceObj(bytes.Length, start, stop, step, out int first, out int take, out int stride))
                return Fail("ValueError", "slice step cannot be zero");
            return SliceBytesResolved(bytes, first, take, stride);
        }
#endif
        return SliceIListSlow((IList)source, start, stop, step);
    }
    public static object SliceStep(object source, object? start, object? stop, long step)
    {
        if (source is string ascii && stop is null && step == 1
            && start is PyInt offset && offset.TryGetInt64(out long off) && off >= 0 && Ascii.IsValid(ascii))
            return off >= ascii.Length ? string.Empty : ascii[(int)off..];
#if IMRE_HAS_INTLIST
        if (source is PyIntList intList)
            return PyIntList.SliceStep(intList, start, stop, step);
#endif
        bool reverse = step < 0;
        if (source is List<object?> list)
        {
            int len = list.Count;
            int first = ClampObjectBound(start, len, reverse, reverse ? len - 1 : 0);
            int last = ClampObjectBound(stop, len, reverse, reverse ? -1 : len);
            int take = ComputeSliceCount(first, last, step, out int stride);
            return SliceListResolved(list, first, take, stride);
        }
        if (source is string text)
            return SliceStringStep(text, start, stop, step);
#if IMRE_HAS_BYTES
        if (source is byte[] bytes)
        {
            int len = bytes.Length;
            int first = ClampObjectBound(start, len, reverse, reverse ? len - 1 : 0);
            int last = ClampObjectBound(stop, len, reverse, reverse ? -1 : len);
            int take = ComputeSliceCount(first, last, step, out int stride);
            return SliceBytesResolved(bytes, first, take, stride);
        }
#endif
        var ilist = (IList)source;
        int count = ilist.Count;
        int f = ClampObjectBound(start, count, reverse, reverse ? count - 1 : 0);
        int l = ClampObjectBound(stop, count, reverse, reverse ? -1 : count);
        int t = ComputeSliceCount(f, l, step, out int st);
        var outList = new List<object?>(t);
        for (int i = 0, idx = f; i < t; i++, idx += st)
            outList.Add(ilist[idx]);
        return outList;
    }
    private static List<object?> SliceListResolved(List<object?> list, int first, int take, int stride)
    {
        if (take == 0) return new List<object?>();
        var result = new List<object?>(take);
        CollectionsMarshal.SetCount(result, take);
        ReadOnlySpan<object?> src = CollectionsMarshal.AsSpan(list);
        Span<object?> dst = CollectionsMarshal.AsSpan(result);
        if (stride == 1)
        {
            src.Slice(first, take).CopyTo(dst);
        }
        else
        {
            int idx = first;
            for (int i = 0; i < take; i++, idx += stride)
                dst[i] = src[idx];
        }
        return result;
    }
#if IMRE_HAS_BYTES
    private static byte[] SliceBytesResolved(byte[] bytes, int first, int take, int stride)
    {
        if (take == 0) return Array.Empty<byte>();
        byte[] result = new byte[take];
        if (stride == 1)
        {
            Buffer.BlockCopy(bytes, first, result, 0, take);
        }
        else
        {
            int idx = first;
            for (int i = 0; i < take; i++, idx += stride)
                result[i] = bytes[idx];
        }
        return result;
    }
#endif
    private static object SliceStringObj(string text, object? start, object? stop, object? step)
    {
        if (Ascii.IsValid(text))
        {
            if (!TryResolveSliceObj(text.Length, start, stop, step, out int first, out int take, out int stride))
                return Fail("ValueError", "slice step cannot be zero");
            return SliceAsciiResolved(text, first, take, stride);
        }
        return SliceUnicodeStringObj(text, start, stop, step);
    }
    private static string SliceStringStep(string text, object? start, object? stop, long step)
    {
        bool reverse = step < 0;
        if (Ascii.IsValid(text))
        {
            int len = text.Length;
            int first = ClampObjectBound(start, len, reverse, reverse ? len - 1 : 0);
            int last = ClampObjectBound(stop, len, reverse, reverse ? -1 : len);
            int take = ComputeSliceCount(first, last, step, out int stride);
            return SliceAsciiResolved(text, first, take, stride);
        }
        return SliceUnicodeStringStep(text, start, stop, step);
    }
    private static string SliceAsciiResolved(string text, int first, int take, int stride)
    {
        if (take == 0) return string.Empty;
        if (stride == 1) return text.Substring(first, take);
        return string.Create(take, (text, first, stride), static (dst, state) =>
        {
            string s = state.text;
            int idx = state.first;
            int step = state.stride;
            for (int i = 0; i < dst.Length; i++, idx += step)
                dst[i] = s[idx];
        });
    }
    [MethodImpl(MethodImplOptions.NoInlining)]
    private static object SliceUnicodeStringObj(string text, object? start, object? stop, object? step)
    {
        var runes = new List<Rune>(text.Length);
        foreach (Rune r in text.EnumerateRunes())
            runes.Add(r);
        if (!TryResolveSliceObj(runes.Count, start, stop, step, out int first, out int take, out int stride))
            return Fail("ValueError", "slice step cannot be zero");
        return BuildRuneSlice(runes, first, take, stride);
    }
    [MethodImpl(MethodImplOptions.NoInlining)]
    private static string SliceUnicodeStringStep(string text, object? start, object? stop, long step)
    {
        var runes = new List<Rune>(text.Length);
        foreach (Rune r in text.EnumerateRunes())
            runes.Add(r);
        bool reverse = step < 0;
        int len = runes.Count;
        int first = ClampObjectBound(start, len, reverse, reverse ? len - 1 : 0);
        int last = ClampObjectBound(stop, len, reverse, reverse ? -1 : len);
        int take = ComputeSliceCount(first, last, step, out int stride);
        return BuildRuneSlice(runes, first, take, stride);
    }
    private static string BuildRuneSlice(List<Rune> runes, int first, int take, int stride)
    {
        if (take == 0) return string.Empty;
        var sb = new StringBuilder(take);
        Span<char> buf = stackalloc char[2];
        int idx = first;
        for (int i = 0; i < take; i++, idx += stride)
        {
            int written = runes[idx].EncodeToUtf16(buf);
            sb.Append(buf[..written]);
        }
        return sb.ToString();
    }
    [MethodImpl(MethodImplOptions.NoInlining)]
    private static object SliceIListSlow(IList source, object? start, object? stop, object? step)
    {
        if (!TryResolveSliceObj(source.Count, start, stop, step, out int first, out int take, out int stride))
            return Fail("ValueError", "slice step cannot be zero");
        var list = new List<object?>(take);
        for (int i = 0, idx = first; i < take; i++, idx += stride)
            list.Add(source[idx]);
        return list;
    }
    public static object SliceSum(object source, object? start, object? stop, object? step)
    {
#if IMRE_HAS_INTLIST
        if (source is PyIntList intList)
            return intList.SliceSumObj(start, stop, step);
#endif
        if (source is List<object?> list)
        {
            if (!TryResolveSliceObj(list.Count, start, stop, step, out int first, out int take, out int stride))
                return Fail("ValueError", "slice step cannot be zero");
            return PyInt.Box(SliceSumListResolved(list, first, take, stride));
        }
        var result = Slice(source, start, stop, step);
        if (result is Failure) return result;
        var ilist = (IList)result;
        PyInt total = default;
        for (int i = 0; i < ilist.Count; i++)
            total = PyInt.Add(total, PyInt.FromObject(ilist[i]!));
        return PyInt.Box(total);
    }
    public static PyInt SliceSumStep(object source, object? start, object? stop, long step)
    {
#if IMRE_HAS_INTLIST
        if (source is PyIntList intList)
            return PyIntList.SliceSumStep(intList, start, stop, step);
#endif
        if (source is List<object?> list)
        {
            bool reverse = step < 0;
            int len = list.Count;
            int first = ClampObjectBound(start, len, reverse, reverse ? len - 1 : 0);
            int last = ClampObjectBound(stop, len, reverse, reverse ? -1 : len);
            int take = ComputeSliceCount(first, last, step, out int stride);
            return SliceSumListResolved(list, first, take, stride);
        }
        var ilist = (IList)SliceStep(source, start, stop, step);
        PyInt total = default;
        for (int i = 0; i < ilist.Count; i++)
            total = PyInt.Add(total, PyInt.FromObject(ilist[i]!));
        return total;
    }
    private static PyInt SliceSumListResolved(List<object?> list, int first, int take, int stride)
    {
        if (take == 0) return default;
        ReadOnlySpan<object?> src = CollectionsMarshal.AsSpan(list);
        long acc = 0;
        int idx = first;
        for (int n = 0; n < take; n++, idx += stride)
        {
            if (src[idx] is PyInt pi && pi.TryGetInt64(out long v))
            {
                long next = unchecked(acc + v);
                if (((acc ^ next) & (v ^ next)) >= 0)
                {
                    acc = next;
                    continue;
                }
            }
            PyInt total = new PyInt(acc);
            for (int k = n; k < take; k++, idx += stride)
                total = PyInt.Add(total, PyInt.FromObject(src[idx]!));
            return total;
        }
        return new PyInt(acc);
    }
#endif
#if IMRE_HAS_CONCAT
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
#endif
#if IMRE_HAS_JOIN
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
#endif
#if IMRE_HAS_STARTSWITH
    public static bool StartsWithValue(object text, object prefix) => ((string)text).StartsWith((string)prefix, StringComparison.Ordinal);
    public static object StartsWith(object text, object prefix) => Boolean(StartsWithValue(text, prefix));
#endif
#if IMRE_HAS_STRIP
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
#endif
}
