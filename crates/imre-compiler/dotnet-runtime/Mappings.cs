using System.Collections;
using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using System.Text;

namespace Imre.Managed;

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

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static void DictSetVoid(object mapping, object? key, object? value)
    {
        if (mapping is PyDict dict)
            dict.Set(key, value);
        else
            ((IDictionary)mapping)[key!] = value;
    }

    public static object? DictAddInt64(object mapping, object? key, long delta)
    {
        if (mapping is PyDict dict)
            return dict.TryAddInt64(key, delta) ? null : Fail("KeyError", KeyRepr(key));
        var table = (IDictionary)mapping;
        if (!table.Contains(key!))
            return Fail("KeyError", KeyRepr(key));
        table[key!] = PyInt.Box(PyInt.Add(PyInt.FromObject(table[key!]!), new PyInt(delta)));
        return null;
    }

    public static object? DictAddInt(object mapping, object? key, PyInt delta)
    {
        if (mapping is PyDict dict)
            return dict.TryAddInt(key, delta) ? null : Fail("KeyError", KeyRepr(key));
        var table = (IDictionary)mapping;
        if (!table.Contains(key!))
            return Fail("KeyError", KeyRepr(key));
        table[key!] = PyInt.Box(PyInt.Add(PyInt.FromObject(table[key!]!), delta));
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

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static object? DictTryGet(object mapping, object? key)
    {
        if (mapping is PyDict dict)
            return dict.TryGet(key, out object? value) ? value : null;
        var table = (IDictionary)mapping;
        return table.Contains(key!) ? table[key!] : null;
    }

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static object? DictGetDefault(object mapping, object? key, object? defaultValue)
    {
        if (mapping is PyDict dict)
            return dict.TryGet(key, out object? value) ? value : defaultValue;
        var table = (IDictionary)mapping;
        return table.Contains(key!) ? table[key!] : defaultValue;
    }

    public static object? DictSetDefault(object mapping, object? key, object? defaultValue)
    {
        if (mapping is PyDict dict)
            return dict.SetDefault(key, defaultValue);
        var table = (IDictionary)mapping;
        if (table.Contains(key!))
            return table[key!];
        table[key!] = defaultValue;
        return defaultValue;
    }

    public static object? DictPop(object mapping, object? key)
    {
        if (mapping is PyDict dict)
        {
            if (dict.TryPop(key, out object? value))
                return value;
            return Fail("KeyError", KeyRepr(key));
        }
        var table = (IDictionary)mapping;
        if (!table.Contains(key!))
            return Fail("KeyError", KeyRepr(key));
        object? existing = table[key!];
        table.Remove(key!);
        return existing;
    }

    public static object? DictPopDefault(object mapping, object? key, object? defaultValue)
    {
        if (mapping is PyDict dict)
            return dict.TryPop(key, out object? value) ? value : defaultValue;
        var table = (IDictionary)mapping;
        if (!table.Contains(key!))
            return defaultValue;
        object? existing = table[key!];
        table.Remove(key!);
        return existing;
    }

    public static object DictCopy(object mapping)
    {
        if (mapping is PyDict dict)
            return dict.Copy();
        var copy = new PyDict();
        copy.UpdateFrom((IDictionary)mapping);
        return copy;
    }

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static bool DictContainsValue(object? key, object mapping)
    {
        if (mapping is PyDict dict)
            return dict.ContainsKey(key);
        return ((IDictionary)mapping).Contains(key!);
    }

    public static object? DictClear(object mapping)
    {
        if (mapping is PyDict dict)
            dict.Clear();
        else
            ((IDictionary)mapping).Clear();
        return null;
    }

    public static object DictKeysIter(object mapping) => new PyDictIterator((PyDict)mapping);
    public static object DictItemsIter(object mapping) => new PyDictIterator((PyDict)mapping);
    public static object? IterAdvancePair(object iterator) => ((PyDictIterator)iterator).NextPair();
    public static object? IterCurrentKey(object iterator) => ((PyDictIterator)iterator).CurrentKey;
    public static object? IterCurrentValue(object iterator) => ((PyDictIterator)iterator).CurrentValue;

    public static object NewSet() => new PySet();
    public static object? SetAdd(object set, object? item) { ((PySet)set).Add(item); return null; }
    public static object? SetDiscard(object set, object? item) { ((PySet)set).Discard(item); return null; }
    public static object? SetUpdate(object set, object source) { ((PySet)set).UpdateFrom(source); return null; }
    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static bool SetContainsValue(object? key, object set) => ((PySet)set).Contains(key);
    public static object SetIter(object set) => new PySetIterator((PySet)set);

    public static object KeySet(object source)
    {
        if (source is PyDict dict)
        {
            var result = new PySet(dict.Count);
            dict.CopyKeysTo(result);
            return result;
        }
        if (source is PySet set)
        {
            var result = new PySet(set.Count);
            result.UpdateFrom(set);
            return result;
        }
        var fallback = new PySet();
        fallback.UpdateFrom(source);
        return fallback;
    }

    public static object KeyUnion(object left, object right)
    {
        var result = (PySet)KeySet(left);
        if (!ReferenceEquals(left, right))
            result.UpdateFrom(right);
        return result;
    }

    public static object KeyIntersection(object left, object right)
    {
        var result = new PySet();
        if (left is PyDict leftDict)
        {
            int count = leftDict.Count;
            for (int i = 0; i < count; i++)
            {
                object key = leftDict.GetRawAt(i).Key;
                if (ContainsNormalizedKey(right, key))
                    result.AddNormalized(key);
            }
        }
        else if (left is PySet leftSet)
        {
            var en = leftSet.GetRawEnumerator();
            while (en.MoveNext())
            {
                if (ContainsNormalizedKey(right, en.Current))
                    result.AddNormalized(en.Current);
            }
        }
        return result;
    }

    public static object KeyDifference(object left, object right)
    {
        var result = new PySet();
        if (left is PyDict leftDict)
        {
            int count = leftDict.Count;
            for (int i = 0; i < count; i++)
            {
                object key = leftDict.GetRawAt(i).Key;
                if (!ContainsNormalizedKey(right, key))
                    result.AddNormalized(key);
            }
        }
        else if (left is PySet leftSet)
        {
            var en = leftSet.GetRawEnumerator();
            while (en.MoveNext())
            {
                if (!ContainsNormalizedKey(right, en.Current))
                    result.AddNormalized(en.Current);
            }
        }
        return result;
    }

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    private static bool ContainsNormalizedKey(object container, object normalizedKey) => container switch
    {
        PyDict dict => dict.ContainsNormalized(normalizedKey),
        PySet set => set.ContainsNormalized(normalizedKey),
        _ => false
    };

    internal static Failure DictSizeChanged() => Fail("RuntimeError", "dictionary changed size during iteration");
    internal static Failure SetSizeChanged() => Fail("RuntimeError", "Set changed size during iteration");

    public static object DictGatherStrInt(object textObj, object dictObj)
    {
        string text = (string)textObj;
        var dict = (PyDict)dictObj;
        if (text.Length == 0)
            return new PyIntList();
        if (Ascii.IsValid(text))
        {
            AsciiIntCache cache = dict.GetAsciiIntCache();
            if (cache.AllSmall)
            {
                int len = text.Length;
                long[] dst = new long[len];
                long[] values = cache.Values;
                byte[] state = cache.State;
                for (int i = 0; i < len; i++)
                {
                    char ch = text[i];
                    if (state[ch] == 0)
                        return Fail("KeyError", Repr(AsciiCharString(ch)));
                    dst[i] = values[ch];
                }
                return new PyIntList(dst, len);
            }
        }
        return DictGatherStrIntSlow(text, dict);
    }

    [MethodImpl(MethodImplOptions.NoInlining)]
    private static object DictGatherStrIntSlow(string text, PyDict dict)
    {
        AsciiIntCache cache = dict.GetAsciiIntCache();
        object?[] raw = cache.Raw;
        var result = new PyIntList(text.Length);
        foreach (Rune rune in text.EnumerateRunes())
        {
            if (rune.Value < 128)
            {
                object? value = raw[rune.Value];
                if (value is null)
                    return Fail("KeyError", Repr(AsciiCharString((char)rune.Value)));
                PyIntList.AppendPyInt(result, PyInt.FromObject(value));
            }
            else
            {
                string key = rune.ToString();
                if (!dict.TryGet(key, out object? value))
                    return Fail("KeyError", Repr(key));
                PyIntList.AppendPyInt(result, PyInt.FromObject(value!));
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
            return new PyIntList();
        if (Ascii.IsValid(bytes))
        {
            AsciiIntCache cache = dict.GetAsciiIntCache();
            if (cache.AllSmall)
            {
                long[] dst = new long[len];
                long[] values = cache.Values;
                byte[] state = cache.State;
                for (int i = 0; i < len; i++)
                {
                    byte b = bytes[i];
                    if (state[b] == 0)
                        return Fail("KeyError", Repr(AsciiCharString((char)b)));
                    dst[i] = values[b];
                }
                return new PyIntList(dst, len);
            }
        }
        return DictGatherBytesIntSlow(bytes, dict);
    }

    [MethodImpl(MethodImplOptions.NoInlining)]
    private static object DictGatherBytesIntSlow(byte[] bytes, PyDict dict)
    {
        AsciiIntCache cache = dict.GetAsciiIntCache();
        object?[] raw = cache.Raw;
        var result = new PyIntList(bytes.Length);
        ReadOnlySpan<byte> span = bytes;
        while (!span.IsEmpty)
        {
            byte first = span[0];
            if (first < 128)
            {
                object? value = raw[first];
                if (value is null)
                    return Fail("KeyError", Repr(AsciiCharString((char)first)));
                PyIntList.AppendPyInt(result, PyInt.FromObject(value));
                span = span[1..];
            }
            else
            {
                Rune.DecodeFromUtf8(span, out Rune rune, out int consumed);
                string key = rune.ToString();
                if (!dict.TryGet(key, out object? value))
                    return Fail("KeyError", Repr(key));
                PyIntList.AppendPyInt(result, PyInt.FromObject(value!));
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
