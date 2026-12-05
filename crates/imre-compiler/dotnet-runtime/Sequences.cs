using System.Collections;
using System.Globalization;
using System.Numerics;
using System.Runtime.CompilerServices;
using System.Text;

namespace Imre.Managed;
public static partial class Runtime
{
    public static object ToBool(object? value) => Boolean(Truth(value));
    public static object IsNone(object? value) => Boolean(value == null);
    public static object IsPresent(object? value) => Boolean(value != null);
    public static string StringifyInt64(long value) => value.ToString(CultureInfo.InvariantCulture);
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
            if (long.TryParse(text, NumberStyles.Integer, CultureInfo.InvariantCulture, out long small))
                return new PyInt(small);
            return ParseBigOrFail(text);
        }
        if (value is PyInt) return value;
        if (value is bool flag) return new PyInt(flag ? 1L : 0L);
        return PyInt.FromObject(value);
    }
    [MethodImpl(MethodImplOptions.NoInlining)]
    private static object ParseBigOrFail(string text)
    {
        if (BigInteger.TryParse(text, NumberStyles.Integer, CultureInfo.InvariantCulture, out var integer))
            return PyInt.FromBigInteger(integer);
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
    public static object JoinText(object values) => string.Concat(((IList)values).Cast<string>());
    public static bool StartsWithValue(object text, object prefix) => ((string)text).StartsWith((string)prefix, StringComparison.Ordinal);
    public static object StartsWith(object text, object prefix) => Boolean(StartsWithValue(text, prefix));
    public static object StringIter(object text) => ((IEnumerable<byte>)Encoding.UTF8.GetBytes((string)text)).GetEnumerator();
    public static object? NextByte(object iterator)
    {
        int value = NextByteValue(iterator);
        return value < 0 ? null : new PyInt(value);
    }
    public static int NextByteValue(object iterator)
    {
        var bytes = (IEnumerator<byte>)iterator;
        return bytes.MoveNext() ? bytes.Current : -1;
    }
}
