using System.Collections;
using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using System.Text;

namespace Imre.Managed;

internal sealed class PyKeyComparer : IEqualityComparer<object>
{
    public static readonly PyKeyComparer Instance = new();

    public new bool Equals(object? x, object? y)
    {
        if (ReferenceEquals(x, y)) return true;
        if (x is null || y is null) return false;
        if (x is string sx && y is string sy) return string.Equals(sx, sy, StringComparison.Ordinal);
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
        if (x is byte[] bax && y is byte[] bay)
            return bax.AsSpan().SequenceEqual(bay);
        return x.Equals(y);
    }

    public int GetHashCode(object obj)
    {
        if (obj is string s) return StringComparer.Ordinal.GetHashCode(s);
        if (obj is PyInt pi) return pi.GetHashCode();
        if (obj is bool b) return (b ? 1L : 0L).GetHashCode();
        if (obj is byte[] bytes)
        {
            var hash = new HashCode();
            hash.AddBytes(bytes);
            return hash.ToHashCode();
        }
        return obj.GetHashCode();
    }
}

public sealed class PyDict : IDictionary, ICollection, IEnumerable
{
    private static readonly object NullKey = new();
    private readonly OrderedDictionary<object, object?> entries = new(PyKeyComparer.Instance);
    private object?[]? asciiIntCache;

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    private static object NormalizeKey(object? key) => key ?? NullKey;

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    private static object? DenormalizeKey(object key) => ReferenceEquals(key, NullKey) ? null : key;

    public int Count => entries.Count;
    public bool IsFixedSize => false;
    public bool IsReadOnly => false;
    public bool IsSynchronized => false;
    public object SyncRoot => ((ICollection)entries).SyncRoot;

    public ICollection Keys => entries.Keys.Select(DenormalizeKey).ToList();
    public ICollection Values => entries.Values.ToList();

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public bool TryGet(object? key, out object? value) =>
        entries.TryGetValue(NormalizeKey(key), out value);

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public void Set(object? key, object? value)
    {
        asciiIntCache = null;
        entries[NormalizeKey(key)] = value;
    }

    public void UpdateFrom(PyDict other)
    {
        asciiIntCache = null;
        foreach (var kv in other.entries)
            entries[kv.Key] = kv.Value;
    }

    public void UpdateFrom(IDictionary other)
    {
        if (other is PyDict pyDict)
        {
            UpdateFrom(pyDict);
            return;
        }
        asciiIntCache = null;
        foreach (DictionaryEntry entry in other)
            entries[NormalizeKey(entry.Key)] = entry.Value;
    }

    public void Clear()
    {
        asciiIntCache = null;
        entries.Clear();
    }

    public bool Contains(object key) => entries.ContainsKey(NormalizeKey(key));

    public void Add(object key, object? value)
    {
        asciiIntCache = null;
        entries.Add(NormalizeKey(key), value);
    }

    public void Remove(object key)
    {
        asciiIntCache = null;
        entries.Remove(NormalizeKey(key));
    }

    public object? this[object key]
    {
        get => entries[NormalizeKey(key)];
        set => Set(key, value);
    }

    public void CopyTo(Array array, int index) => ((ICollection)entries).CopyTo(array, index);
    public IDictionaryEnumerator GetEnumerator() => ((IDictionary)entries).GetEnumerator();
    IEnumerator IEnumerable.GetEnumerator() => ((IEnumerable)entries).GetEnumerator();

    internal object?[] GetAsciiIntCache()
    {
        if (asciiIntCache is { } cached)
            return cached;
        return BuildAsciiIntCache();
    }

    [MethodImpl(MethodImplOptions.NoInlining)]
    private object?[] BuildAsciiIntCache()
    {
        var table = new object?[128];
        foreach (var kv in entries)
        {
            if (kv.Key is string key && key.Length == 1 && key[0] < 128 && kv.Value is not null)
                table[key[0]] = kv.Value;
        }
        asciiIntCache = table;
        return table;
    }
}

public static partial class Runtime
{
    public static object NewDict() => new PyDict();

    public static object? DictSet(object mapping, object? key, object? value)
    {
        if (mapping is PyDict dict)
            dict.Set(key, value);
        else
            ((IDictionary)mapping)[key!] = value;
        return null;
    }

    public static object? DictUpdate(object mapping, object other)
    {
        if (mapping is PyDict dict)
            dict.UpdateFrom((IDictionary)other);
        else
        {
            var dst = (IDictionary)mapping;
            foreach (DictionaryEntry entry in (IDictionary)other)
                dst[entry.Key] = entry.Value;
        }
        return null;
    }

    public static object? DictGet(object mapping, object? key)
    {
        if (mapping is PyDict dict)
        {
            if (dict.TryGet(key, out object? value))
                return value;
            return Fail("KeyError", KeyRepr(key));
        }
        var table = (IDictionary)mapping;
        if (table.Contains(key!))
            return table[key!];
        return Fail("KeyError", KeyRepr(key));
    }

    public static object DictGatherStrInt(object textObj, object dictObj)
    {
        string text = (string)textObj;
        var dict = (PyDict)dictObj;
        if (text.Length == 0)
            return new List<object?>();
        if (Ascii.IsValid(text))
        {
            object?[] cache = dict.GetAsciiIntCache();
            int len = text.Length;
            var result = new List<object?>(len);
            CollectionsMarshal.SetCount(result, len);
            Span<object?> dst = CollectionsMarshal.AsSpan(result);
            for (int i = 0; i < len; i++)
            {
                char ch = text[i];
                object? value = cache[ch];
                if (value is null)
                    return Fail("KeyError", Repr(AsciiCharString(ch)));
                dst[i] = value;
            }
            return result;
        }
        return DictGatherStrIntSlow(text, dict);
    }

    [MethodImpl(MethodImplOptions.NoInlining)]
    private static object DictGatherStrIntSlow(string text, PyDict dict)
    {
        object?[] cache = dict.GetAsciiIntCache();
        var result = new List<object?>(text.Length);
        foreach (Rune rune in text.EnumerateRunes())
        {
            if (rune.Value < 128)
            {
                object? value = cache[rune.Value];
                if (value is null)
                    return Fail("KeyError", Repr(AsciiCharString((char)rune.Value)));
                result.Add(value);
            }
            else
            {
                string key = rune.ToString();
                if (!dict.TryGet(key, out object? value))
                    return Fail("KeyError", Repr(key));
                result.Add(value);
            }
        }
        return result;
    }

    public static object DictGatherBytesInt(object bytesObj, object dictObj)
    {
        byte[] bytes = (byte[])bytesObj;
        var dict = (PyDict)dictObj;
        int len = bytes.Length;
        if (len == 0)
            return new List<object?>();
        if (Ascii.IsValid(bytes))
        {
            object?[] cache = dict.GetAsciiIntCache();
            var result = new List<object?>(len);
            CollectionsMarshal.SetCount(result, len);
            Span<object?> dst = CollectionsMarshal.AsSpan(result);
            for (int i = 0; i < len; i++)
            {
                byte b = bytes[i];
                object? value = cache[b];
                if (value is null)
                    return Fail("KeyError", Repr(AsciiCharString((char)b)));
                dst[i] = value;
            }
            return result;
        }
        return DictGatherBytesIntSlow(bytes, dict);
    }

    [MethodImpl(MethodImplOptions.NoInlining)]
    private static object DictGatherBytesIntSlow(byte[] bytes, PyDict dict)
    {
        object?[] cache = dict.GetAsciiIntCache();
        var result = new List<object?>(bytes.Length);
        ReadOnlySpan<byte> span = bytes;
        while (!span.IsEmpty)
        {
            byte first = span[0];
            if (first < 128)
            {
                object? value = cache[first];
                if (value is null)
                    return Fail("KeyError", Repr(AsciiCharString((char)first)));
                result.Add(value);
                span = span[1..];
            }
            else
            {
                Rune.DecodeFromUtf8(span, out Rune rune, out int consumed);
                string key = rune.ToString();
                if (!dict.TryGet(key, out object? value))
                    return Fail("KeyError", Repr(key));
                result.Add(value);
                span = span[consumed..];
            }
        }
        return result;
    }

    private static string KeyRepr(object? key) => key switch
    {
        null => "None",
        string s => Repr(s),
        bool b => b ? "True" : "False",
        PyInt i => i.ToString(),
        byte[] bytes => BytesRepr(bytes),
        _ => key.ToString() ?? string.Empty
    };

    private static string BytesRepr(byte[] bytes)
    {
        bool hasSingle = false, hasDouble = false;
        foreach (byte b in bytes)
        {
            if (b == (byte)'\'') hasSingle = true;
            else if (b == (byte)'"') hasDouble = true;
        }
        char quote = hasSingle && !hasDouble ? '"' : '\'';
        var sb = new StringBuilder(bytes.Length + 3);
        sb.Append('b').Append(quote);
        foreach (byte b in bytes)
        {
            switch (b)
            {
                case 9: sb.Append("\\t"); break;
                case 10: sb.Append("\\n"); break;
                case 13: sb.Append("\\r"); break;
                case 92: sb.Append("\\\\"); break;
                default:
                    if (b == (byte)quote)
                        sb.Append('\\').Append(quote);
                    else if (b is >= 32 and <= 126)
                        sb.Append((char)b);
                    else
                        sb.Append($"\\x{b:x2}");
                    break;
            }
        }
        return sb.Append(quote).ToString();
    }
}
