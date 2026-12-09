using System.Collections;
using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using System.Text;

namespace Imre.Managed;

public sealed class PyDict : IDictionary, ICollection, IEnumerable
{
    private readonly OrderedDictionary<object, object?> entries;
#if IMRE_HAS_DICT_GATHER
    private AsciiIntCache? asciiIntCache;
#endif
    private int sizeVersion;

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    private void InvalidateAsciiIntCache()
    {
#if IMRE_HAS_DICT_GATHER
        asciiIntCache = null;
#endif
    }

    public PyDict() => entries = new OrderedDictionary<object, object?>(PyKeyComparer.Instance);
    public PyDict(int capacity) => entries = new OrderedDictionary<object, object?>(capacity, PyKeyComparer.Instance);

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    private static object NormalizeKey(object? key) => PyKeyComparer.Normalize(key);

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    private static object? DenormalizeKey(object key) => PyKeyComparer.Denormalize(key);

    public static PyDict New() => new();

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static long Length(PyDict dict) => dict.entries.Count;

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static bool ToBool(PyDict dict) => dict.entries.Count != 0;

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static void SetObj(PyDict dict, object? key, object? value) => dict.Set(key, value);

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static bool ContainsKeyObj(PyDict dict, object? key) => dict.ContainsKey(key);

    public static PyDict CopyDict(PyDict dict) => dict.Copy();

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
        InvalidateAsciiIntCache();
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
        InvalidateAsciiIntCache();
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
        InvalidateAsciiIntCache();
        PyInt current = PyInt.FromObject(entries.GetAt(index).Value!);
        entries.SetAt(index, PyInt.Box(PyInt.Add(current, delta)));
        return true;
    }

    public object? SetDefault(object? key, object? defaultValue)
    {
        object normalized = NormalizeKey(key);
        if (entries.TryGetValue(normalized, out object? existing))
            return existing;
        InvalidateAsciiIntCache();
        entries[normalized] = defaultValue;
        sizeVersion++;
        return defaultValue;
    }

    public bool TryPop(object? key, out object? value)
    {
        object normalized = NormalizeKey(key);
        if (!entries.Remove(normalized, out value))
            return false;
        InvalidateAsciiIntCache();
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
        InvalidateAsciiIntCache();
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
#if IMRE_HAS_STRINTMAP
        if (other is StrIntMap sim)
        {
            sim.CopyEntriesTo(this);
            return;
        }
#endif
        InvalidateAsciiIntCache();
        int before = entries.Count;
        foreach (DictionaryEntry entry in other)
            entries[NormalizeKey(entry.Key)] = entry.Value;
        if (entries.Count != before)
            sizeVersion++;
    }

    public void Clear()
    {
        if (entries.Count == 0) return;
        InvalidateAsciiIntCache();
        entries.Clear();
        sizeVersion++;
    }

    public bool Contains(object key) => entries.ContainsKey(NormalizeKey(key));

    public void Add(object key, object? value)
    {
        InvalidateAsciiIntCache();
        entries.Add(NormalizeKey(key), value);
        sizeVersion++;
    }

    public void Remove(object key)
    {
        if (entries.Remove(NormalizeKey(key)))
        {
            InvalidateAsciiIntCache();
            sizeVersion++;
        }
    }

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    internal KeyValuePair<object, object?> GetRawAt(int index) => entries.GetAt(index);

#if IMRE_HAS_PYSET
    internal void CopyKeysTo(PySet target)
    {
        int count = entries.Count;
        target.EnsureCapacity(target.Count + count);
        for (int i = 0; i < count; i++)
            target.AddNormalized(entries.GetAt(i).Key);
    }
#endif

    internal bool ContainsNormalized(object key) => entries.ContainsKey(key);

    public object? this[object key]
    {
        get => entries[NormalizeKey(key)];
        set => Set(key, value);
    }

    public void CopyTo(Array array, int index) => ((ICollection)entries).CopyTo(array, index);
    public IDictionaryEnumerator GetEnumerator() => ((IDictionary)entries).GetEnumerator();
    IEnumerator IEnumerable.GetEnumerator() => ((IEnumerable)entries).GetEnumerator();

#if IMRE_HAS_DICT_GATHER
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
#endif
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
