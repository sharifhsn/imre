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
        if (x is byte[] bax && y is byte[] bay)
            return bax.AsSpan().SequenceEqual(bay);
        if (x is List<object?> listX && y is List<object?> listY)
        {
            if (listX.Count != listY.Count) return false;
            for (int i = 0; i < listX.Count; i++)
            {
                if (!Runtime.EqValue(listX[i], listY[i])) return false;
            }
            return true;
        }
        if (x is PyIntList intListX)
            return intListX.ListEquals(y);
        if (y is PyIntList intListY)
            return intListY.ListEquals(x);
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
        if (obj is byte[] bytes)
        {
            var hash = new HashCode();
            hash.AddBytes(bytes);
            return hash.ToHashCode();
        }
        if (obj is List<object?> list)
        {
            var hash = new HashCode();
            hash.Add(list.Count);
            for (int i = 0; i < list.Count; i++)
                hash.Add(Instance.GetHashCode(Normalize(list[i])));
            return hash.ToHashCode();
        }
        if (obj is PyIntList intList)
        {
            var hash = new HashCode();
            int n = intList.Count;
            hash.Add(n);
            for (int i = 0; i < n; i++)
                hash.Add(PyIntList.GetUnsafe(intList, i).GetHashCode());
            return hash.ToHashCode();
        }
        return obj.GetHashCode();
    }
}

internal sealed class AsciiIntCache
{
    public readonly long[] Values = new long[128];
    public readonly byte[] State = new byte[128]; // 0 = missing, 1 = small Int64, 2 = big PyInt
    public readonly object?[] Raw = new object?[128];
    public bool AllSmall = true;
}

public sealed class PyDict : IDictionary, ICollection, IEnumerable
{
    private readonly OrderedDictionary<object, object?> entries;
    private AsciiIntCache? asciiIntCache;
    private int sizeVersion;

    public PyDict() => entries = new OrderedDictionary<object, object?>(PyKeyComparer.Instance);
    public PyDict(int capacity) => entries = new OrderedDictionary<object, object?>(capacity, PyKeyComparer.Instance);

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    private static object NormalizeKey(object? key) => PyKeyComparer.Normalize(key);

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    private static object? DenormalizeKey(object key) => PyKeyComparer.Denormalize(key);

    public int Count => entries.Count;
    internal int SizeVersion => sizeVersion;
    public bool IsFixedSize => false;
    public bool IsReadOnly => false;
    public bool IsSynchronized => false;
    public object SyncRoot => ((ICollection)entries).SyncRoot;

    public ICollection Keys
    {
        get
        {
            int count = entries.Count;
            var result = new List<object?>(count);
            for (int i = 0; i < count; i++)
                result.Add(DenormalizeKey(entries.GetAt(i).Key));
            return result;
        }
    }

    public ICollection Values
    {
        get
        {
            int count = entries.Count;
            var result = new List<object?>(count);
            for (int i = 0; i < count; i++)
                result.Add(entries.GetAt(i).Value);
            return result;
        }
    }

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public bool TryGet(object? key, out object? value) =>
        entries.TryGetValue(NormalizeKey(key), out value);

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public bool ContainsKey(object? key) =>
        entries.ContainsKey(NormalizeKey(key));

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public void Set(object? key, object? value)
    {
        asciiIntCache = null;
        int before = entries.Count;
        entries[NormalizeKey(key)] = value;
        if (entries.Count != before)
            sizeVersion++;
    }

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    internal bool TryAddInt64(object? key, long delta)
    {
        int index = entries.IndexOf(NormalizeKey(key));
        if (index < 0)
            return false;
        asciiIntCache = null;
        object? raw = entries.GetAt(index).Value;
        if (raw is PyInt current && current.TryGetInt64(out long x))
        {
            long sum = unchecked(x + delta);
            if (((x ^ sum) & (delta ^ sum)) >= 0)
            {
                entries.SetAt(index, PyInt.Box(sum));
                return true;
            }
        }
        entries.SetAt(index, PyInt.Box(PyInt.Add(PyInt.FromObject(raw!), new PyInt(delta))));
        return true;
    }

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    internal bool TryAddInt(object? key, PyInt delta)
    {
        if (delta.TryGetInt64(out long small))
            return TryAddInt64(key, small);
        int index = entries.IndexOf(NormalizeKey(key));
        if (index < 0)
            return false;
        asciiIntCache = null;
        PyInt current = PyInt.FromObject(entries.GetAt(index).Value!);
        entries.SetAt(index, PyInt.Box(PyInt.Add(current, delta)));
        return true;
    }

    public object? SetDefault(object? key, object? defaultValue)
    {
        object normalized = NormalizeKey(key);
        if (entries.TryGetValue(normalized, out object? existing))
            return existing;
        asciiIntCache = null;
        entries[normalized] = defaultValue;
        sizeVersion++;
        return defaultValue;
    }

    public bool TryPop(object? key, out object? value)
    {
        object normalized = NormalizeKey(key);
        if (!entries.Remove(normalized, out value))
            return false;
        asciiIntCache = null;
        sizeVersion++;
        return true;
    }

    public PyDict Copy()
    {
        int count = entries.Count;
        var copy = new PyDict(count);
        for (int i = 0; i < count; i++)
        {
            var kv = entries.GetAt(i);
            copy.entries.Add(kv.Key, kv.Value);
        }
        return copy;
    }

    public bool DictEquals(PyDict other)
    {
        if (ReferenceEquals(this, other)) return true;
        if (entries.Count != other.entries.Count) return false;
        foreach (var kv in entries)
        {
            if (!other.entries.TryGetValue(kv.Key, out object? otherVal))
                return false;
            if (!Runtime.EqValue(kv.Value, otherVal))
                return false;
        }
        return true;
    }

    public void UpdateFrom(PyDict other)
    {
        asciiIntCache = null;
        int otherCount = other.entries.Count;
        if (otherCount > entries.Count)
            entries.EnsureCapacity(otherCount);
        int before = entries.Count;
        for (int i = 0; i < otherCount; i++)
        {
            var kv = other.entries.GetAt(i);
            entries[kv.Key] = kv.Value;
        }
        if (entries.Count != before)
            sizeVersion++;
    }

    public void UpdateFrom(IDictionary other)
    {
        if (other is PyDict pyDict)
        {
            UpdateFrom(pyDict);
            return;
        }
        asciiIntCache = null;
        int before = entries.Count;
        foreach (DictionaryEntry entry in other)
            entries[NormalizeKey(entry.Key)] = entry.Value;
        if (entries.Count != before)
            sizeVersion++;
    }

    public void Clear()
    {
        if (entries.Count == 0) return;
        asciiIntCache = null;
        entries.Clear();
        sizeVersion++;
    }

    public bool Contains(object key) => entries.ContainsKey(NormalizeKey(key));

    public void Add(object key, object? value)
    {
        asciiIntCache = null;
        entries.Add(NormalizeKey(key), value);
        sizeVersion++;
    }

    public void Remove(object key)
    {
        if (entries.Remove(NormalizeKey(key)))
        {
            asciiIntCache = null;
            sizeVersion++;
        }
    }

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    internal KeyValuePair<object, object?> GetRawAt(int index) => entries.GetAt(index);

    internal void CopyKeysTo(PySet target)
    {
        int count = entries.Count;
        target.EnsureCapacity(target.Count + count);
        for (int i = 0; i < count; i++)
            target.AddNormalized(entries.GetAt(i).Key);
    }

    internal bool ContainsNormalized(object key) => entries.ContainsKey(key);

    public object? this[object key]
    {
        get => entries[NormalizeKey(key)];
        set => Set(key, value);
    }

    public void CopyTo(Array array, int index) => ((ICollection)entries).CopyTo(array, index);
    public IDictionaryEnumerator GetEnumerator() => ((IDictionary)entries).GetEnumerator();
    IEnumerator IEnumerable.GetEnumerator() => ((IEnumerable)entries).GetEnumerator();

    internal AsciiIntCache GetAsciiIntCache()
    {
        if (asciiIntCache is { } cached)
            return cached;
        return BuildAsciiIntCache();
    }

    [MethodImpl(MethodImplOptions.NoInlining)]
    private AsciiIntCache BuildAsciiIntCache()
    {
        var cache = new AsciiIntCache();
        foreach (var kv in entries)
        {
            if (kv.Key is string key && key.Length == 1 && key[0] < 128 && kv.Value is not null)
            {
                char ch = key[0];
                cache.Raw[ch] = kv.Value;
                PyInt pi = PyInt.FromObject(kv.Value);
                if (pi.TryGetInt64(out long small))
                {
                    cache.Values[ch] = small;
                    cache.State[ch] = 1;
                }
                else
                {
                    cache.State[ch] = 2;
                    cache.AllSmall = false;
                }
            }
        }
        asciiIntCache = cache;
        return cache;
    }
}

public sealed class PySet : ICollection, IEnumerable
{
    private readonly HashSet<object> items;
    private int version;

    public PySet() => items = new HashSet<object>(PyKeyComparer.Instance);
    public PySet(int capacity) => items = new HashSet<object>(capacity, PyKeyComparer.Instance);

    public int Count => items.Count;
    internal int Version => version;
    public bool IsSynchronized => false;
    public object SyncRoot => ((ICollection)items).SyncRoot;

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    internal void EnsureCapacity(int capacity) => items.EnsureCapacity(capacity);

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public bool Add(object? item) => AddNormalized(PyKeyComparer.Normalize(item));

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    internal bool AddNormalized(object normalized)
    {
        if (!items.Add(normalized))
            return false;
        version++;
        return true;
    }

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public bool Discard(object? item)
    {
        if (!items.Remove(PyKeyComparer.Normalize(item)))
            return false;
        version++;
        return true;
    }

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public bool Contains(object? item) => items.Contains(PyKeyComparer.Normalize(item));

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    internal bool ContainsNormalized(object normalized) => items.Contains(normalized);

    public void Clear()
    {
        if (items.Count == 0) return;
        items.Clear();
        version++;
    }

    public void UpdateFrom(object source)
    {
        if (source is PySet other)
        {
            if (ReferenceEquals(this, other)) return;
            items.EnsureCapacity(items.Count + other.items.Count);
            foreach (object item in other.items)
                AddNormalized(item);
            return;
        }
        if (source is PyDict dict)
        {
            dict.CopyKeysTo(this);
            return;
        }
        if (source is string text)
        {
            foreach (Rune rune in text.EnumerateRunes())
                Add(rune.Value < 128 ? Runtime.AsciiCharString((char)rune.Value) : rune.ToString());
            return;
        }
        foreach (object? item in (IEnumerable)source)
            Add(item);
    }

    public bool SetEquals(PySet other) =>
        ReferenceEquals(this, other) || (items.Count == other.items.Count && items.SetEquals(other.items));

    internal HashSet<object>.Enumerator GetRawEnumerator() => items.GetEnumerator();

    public void CopyTo(Array array, int index)
    {
        foreach (object item in items)
            array.SetValue(PyKeyComparer.Denormalize(item), index++);
    }

    public IEnumerator GetEnumerator()
    {
        foreach (object item in items)
            yield return PyKeyComparer.Denormalize(item);
    }
}

internal sealed class PyDictIterator
{
    private readonly PyDict dict;
    private readonly int expectedVersion;
    private int index;
    private bool exhausted;

    public object? CurrentKey;
    public object? CurrentValue;

    public PyDictIterator(PyDict dict)
    {
        this.dict = dict;
        expectedVersion = dict.SizeVersion;
    }

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public object? NextKey()
    {
        if (exhausted) return Runtime.StopSentinel;
        if (dict.SizeVersion != expectedVersion)
        {
            exhausted = true;
            return Runtime.DictSizeChanged();
        }
        if (index >= dict.Count)
        {
            exhausted = true;
            return Runtime.StopSentinel;
        }
        var entry = dict.GetRawAt(index++);
        return PyKeyComparer.Denormalize(entry.Key);
    }

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public object? NextPair()
    {
        if (exhausted) return null;
        if (dict.SizeVersion != expectedVersion)
        {
            exhausted = true;
            return Runtime.DictSizeChanged();
        }
        if (index >= dict.Count)
        {
            exhausted = true;
            return null;
        }
        var entry = dict.GetRawAt(index++);
        CurrentKey = PyKeyComparer.Denormalize(entry.Key);
        CurrentValue = entry.Value;
        return this;
    }
}

internal sealed class PySetIterator
{
    private readonly PySet set;
    private readonly int expectedVersion;
    private HashSet<object>.Enumerator enumerator;
    private bool exhausted;

    public PySetIterator(PySet set)
    {
        this.set = set;
        expectedVersion = set.Version;
        enumerator = set.GetRawEnumerator();
    }

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public object? NextKey()
    {
        if (exhausted) return Runtime.StopSentinel;
        if (set.Version != expectedVersion)
        {
            exhausted = true;
            return Runtime.SetSizeChanged();
        }
        if (!enumerator.MoveNext())
        {
            exhausted = true;
            return Runtime.StopSentinel;
        }
        return PyKeyComparer.Denormalize(enumerator.Current);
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
