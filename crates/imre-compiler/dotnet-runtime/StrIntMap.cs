using System.Collections;
using System.Runtime.CompilerServices;

namespace Imre.Managed;

// Non-generic flat power-of-2 bucket-chained map for checked `dict[str, int]`.
// Invariant: `bigValues` is null iff every live entry fits in signed Int64 (`entries[i].Value`).
// Once any arbitrary-precision PyInt is stored, `bigValues` promotes lazily (like PyIntList).
// Insertion order is preserved densely in `entries[0..entryCount]`; deleted slots have `Key == null`.
public sealed class StrIntMap : IDictionary, ICollection, IEnumerable
{
    private struct Entry
    {
        public string? Key;
        public long Value;
        public int Hash;
        public int Next; // 1-based index into entries (0 = end of chain)
    }

    private int[] buckets;
    private Entry[] entries;
    private PyInt[]? bigValues;
#if IMRE_HAS_DICT_GATHER
    private AsciiIntCache? asciiIntCache;
#endif
    private int entryCount;
    private int count;
    private int sizeVersion;

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    private void InvalidateAsciiIntCache()
    {
#if IMRE_HAS_DICT_GATHER
        if (asciiIntCache is not null) asciiIntCache = null;
#endif
    }

    public StrIntMap()
    {
        buckets = Array.Empty<int>();
        entries = Array.Empty<Entry>();
    }

    public StrIntMap(int capacity)
    {
        if (capacity <= 0)
        {
            buckets = Array.Empty<int>();
            entries = Array.Empty<Entry>();
        }
        else
        {
            int bucketLen = BucketSizeForCapacity(capacity);
            buckets = new int[bucketLen];
            entries = new Entry[EntryCapacityForBuckets(bucketLen)];
        }
    }

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    private static int BucketSizeForCapacity(int capacity)
    {
        int b = 8;
        while (b < 0x40000000 && (b - (b >> 2)) < capacity)
            b <<= 1;
        return b;
    }

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    private static int EntryCapacityForBuckets(int bucketLen) => bucketLen - (bucketLen >> 2);

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static StrIntMap New() => new();

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static StrIntMap WithCapacity(int capacity) => new(capacity);

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static StrIntMap FromObject(object? value) =>
        value is StrIntMap map ? map : FromObjectSlow(value);

    [MethodImpl(MethodImplOptions.NoInlining)]
    private static StrIntMap FromObjectSlow(object? value)
    {
        if (value is null)
            return null!;
#if IMRE_HAS_PYDICT
        if (value is PyDict dict)
        {
            var result = new StrIntMap(dict.Count);
            int n = dict.Count;
            for (int i = 0; i < n; i++)
            {
                var kv = dict.GetRawAt(i);
                result.SetPyIntCore((string)PyKeyComparer.Denormalize(kv.Key)!, PyInt.FromObject(kv.Value!));
            }
            return result;
        }
#endif
        var table = (IDictionary)value;
        var converted = new StrIntMap(table.Count);
        foreach (DictionaryEntry entry in table)
            converted.SetPyIntCore((string)entry.Key, PyInt.FromObject(entry.Value!));
        return converted;
    }

    public int Count
    {
        [MethodImpl(MethodImplOptions.AggressiveInlining)]
        get => count;
    }

    internal int SizeVersion => sizeVersion;
    public bool IsFixedSize => false;
    public bool IsReadOnly => false;
    public bool IsSynchronized => false;
    public object SyncRoot => this;

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static long Length(StrIntMap map) => map.count;

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static bool ToBool(StrIntMap map) => map.count != 0;

    [MethodImpl(MethodImplOptions.NoInlining)]
    public static object KeyError(string key) => Runtime.Fail("KeyError", Runtime.KeyRepr(key));

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static void SetInt64(StrIntMap map, string key, long value) => map.SetInt64Core(key, value);

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static void SetPyInt(StrIntMap map, string key, PyInt value) => map.SetPyIntCore(key, value);

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static bool TryAddInt64(StrIntMap map, string key, long delta) => map.TryAddInt64Core(key, delta);

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static bool TryAddPyInt(StrIntMap map, string key, PyInt delta) => map.TryAddPyIntCore(key, delta);

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static int FindIndex(StrIntMap map, string key) => map.FindIndexCore(key);

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static long GetValueAtInt64(StrIntMap map, int index) =>
        map.bigValues is null ? map.entries[index].Value : PyInt.ToInt64(map.bigValues[index]);

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static PyInt GetValueAtPyInt(StrIntMap map, int index) =>
        map.bigValues is null ? new PyInt(map.entries[index].Value) : map.bigValues[index];

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static object? TryGetOrNull(StrIntMap map, string key)
    {
        int idx = map.FindIndexCore(key);
        if (idx < 0) return null;
        return map.bigValues is null ? PyInt.Box(map.entries[idx].Value) : PyInt.Box(map.bigValues[idx]);
    }

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static long GetOrDefaultInt64(StrIntMap map, string key, long defaultValue)
    {
        int idx = map.FindIndexCore(key);
        if (idx < 0) return defaultValue;
        return map.bigValues is null ? map.entries[idx].Value : PyInt.ToInt64(map.bigValues[idx]);
    }

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static PyInt GetOrDefaultPyInt(StrIntMap map, string key, PyInt defaultValue)
    {
        int idx = map.FindIndexCore(key);
        if (idx < 0) return defaultValue;
        return map.bigValues is null ? new PyInt(map.entries[idx].Value) : map.bigValues[idx];
    }

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static object? GetOrDefaultObj(StrIntMap map, string key, object? defaultValue)
    {
        int idx = map.FindIndexCore(key);
        if (idx < 0) return defaultValue;
        return map.bigValues is null ? PyInt.Box(map.entries[idx].Value) : PyInt.Box(map.bigValues[idx]);
    }

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static long SetDefaultInt64(StrIntMap map, string key, long defaultValue)
    {
        int idx = map.FindIndexCore(key);
        if (idx >= 0)
            return map.bigValues is null ? map.entries[idx].Value : PyInt.ToInt64(map.bigValues[idx]);
        map.SetInt64Core(key, defaultValue);
        return defaultValue;
    }

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static PyInt SetDefaultPyInt(StrIntMap map, string key, PyInt defaultValue)
    {
        int idx = map.FindIndexCore(key);
        if (idx >= 0)
            return map.bigValues is null ? new PyInt(map.entries[idx].Value) : map.bigValues[idx];
        map.SetPyIntCore(key, defaultValue);
        return defaultValue;
    }

    public static object? PopObj(StrIntMap map, string key) =>
        map.TryPopPyInt(key, out PyInt value) ? PyInt.Box(value) : KeyError(key);

    public static object? PopDefaultObj(StrIntMap map, string key, object? defaultValue) =>
        map.TryPopPyInt(key, out PyInt value) ? PyInt.Box(value) : defaultValue;

    public static StrIntMap CopyMap(StrIntMap map) => map.Copy();

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static bool ContainsKeyStr(StrIntMap map, string key) => map.FindIndexCore(key) >= 0;

    public static void ClearMap(StrIntMap map) => map.Clear();

    public static void UpdateObj(StrIntMap map, object other) => map.UpdateFrom(other);

    public static object Iter(StrIntMap map) => new StrIntMapIterator(map);

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    internal int FindIndexCore(string key)
    {
        int[] b = buckets;
        if (b.Length == 0) return -1;
        int hash = key.GetHashCode();
        Entry[] es = entries;
        int i = b[hash & (b.Length - 1)] - 1;
        while (i >= 0)
        {
            ref Entry e = ref es[i];
            if (e.Hash == hash && string.Equals(e.Key, key, StringComparison.Ordinal))
                return i;
            i = e.Next - 1;
        }
        return -1;
    }

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    private int FindIndexWithHash(string key, int hash)
    {
        int[] b = buckets;
        if (b.Length == 0) return -1;
        Entry[] es = entries;
        int i = b[hash & (b.Length - 1)] - 1;
        while (i >= 0)
        {
            ref Entry e = ref es[i];
            if (e.Hash == hash && string.Equals(e.Key, key, StringComparison.Ordinal))
                return i;
            i = e.Next - 1;
        }
        return -1;
    }

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    internal void SetInt64Core(string key, long value)
    {
        int hash = key.GetHashCode();
        int[] b = buckets;
        if (b.Length != 0)
        {
            Entry[] es = entries;
            int bucket = hash & (b.Length - 1);
            int i = b[bucket] - 1;
            while (i >= 0)
            {
                ref Entry e = ref es[i];
                if (e.Hash == hash && string.Equals(e.Key, key, StringComparison.Ordinal))
                {
                    InvalidateAsciiIntCache();
                    if (bigValues is null)
                        e.Value = value;
                    else
                        bigValues[i] = new PyInt(value);
                    return;
                }
                i = e.Next - 1;
            }
            if (entryCount < es.Length)
            {
                InvalidateAsciiIntCache();
                int idx = entryCount++;
                ref Entry slot = ref es[idx];
                slot.Key = key;
                slot.Hash = hash;
                slot.Next = b[bucket];
                b[bucket] = idx + 1;
                if (bigValues is null)
                    slot.Value = value;
                else
                    bigValues[idx] = new PyInt(value);
                count++;
                sizeVersion++;
                return;
            }
        }
        InsertInt64Slow(key, hash, value);
    }

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    internal void SetPyIntCore(string key, PyInt value)
    {
        if (bigValues is null && value.TryGetInt64(out long small))
        {
            SetInt64Core(key, small);
            return;
        }
        SetPyIntSlow(key, value);
    }

    [MethodImpl(MethodImplOptions.NoInlining)]
    private void InsertInt64Slow(string key, int hash, long value)
    {
        Resize();
        InvalidateAsciiIntCache();
        int[] b = buckets;
        Entry[] es = entries;
        int bucket = hash & (b.Length - 1);
        int idx = entryCount++;
        ref Entry slot = ref es[idx];
        slot.Key = key;
        slot.Hash = hash;
        slot.Next = b[bucket];
        b[bucket] = idx + 1;
        if (bigValues is null)
            slot.Value = value;
        else
            bigValues[idx] = new PyInt(value);
        count++;
        sizeVersion++;
    }

    [MethodImpl(MethodImplOptions.NoInlining)]
    private void SetPyIntSlow(string key, PyInt value)
    {
        int hash = key.GetHashCode();
        int idx = FindIndexWithHash(key, hash);
        if (idx >= 0)
        {
            InvalidateAsciiIntCache();
            if (bigValues is null)
            {
                if (value.TryGetInt64(out long small))
                {
                    entries[idx].Value = small;
                    return;
                }
                PromoteToBig();
            }
            bigValues![idx] = value;
            return;
        }
        if (entryCount >= entries.Length)
            Resize();
        if (bigValues is null && !value.TryGetInt64(out _))
            PromoteToBig();
        InvalidateAsciiIntCache();
        int[] b = buckets;
        Entry[] es = entries;
        int bucket = hash & (b.Length - 1);
        int newIdx = entryCount++;
        ref Entry slot = ref es[newIdx];
        slot.Key = key;
        slot.Hash = hash;
        slot.Next = b[bucket];
        b[bucket] = newIdx + 1;
        if (bigValues is null)
            slot.Value = PyInt.ToInt64(value);
        else
            bigValues[newIdx] = value;
        count++;
        sizeVersion++;
    }

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    internal bool TryAddInt64Core(string key, long delta)
    {
        int[] b = buckets;
        if (b.Length == 0) return false;
        int hash = key.GetHashCode();
        Entry[] es = entries;
        int i = b[hash & (b.Length - 1)] - 1;
        while (i >= 0)
        {
            ref Entry e = ref es[i];
            if (e.Hash == hash && string.Equals(e.Key, key, StringComparison.Ordinal))
            {
                InvalidateAsciiIntCache();
                if (bigValues is null)
                {
                    long x = e.Value;
                    long sum = unchecked(x + delta);
                    if (((x ^ sum) & (delta ^ sum)) >= 0)
                    {
                        e.Value = sum;
                        return true;
                    }
                }
                AddBigAtSlow(i, new PyInt(delta));
                return true;
            }
            i = e.Next - 1;
        }
        return false;
    }

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    internal bool TryAddPyIntCore(string key, PyInt delta)
    {
        if (delta.TryGetInt64(out long small))
            return TryAddInt64Core(key, small);
        return TryAddBigSlow(key, delta);
    }

    [MethodImpl(MethodImplOptions.NoInlining)]
    private bool TryAddBigSlow(string key, PyInt delta)
    {
        int idx = FindIndexCore(key);
        if (idx < 0) return false;
        InvalidateAsciiIntCache();
        AddBigAtSlow(idx, delta);
        return true;
    }

    [MethodImpl(MethodImplOptions.NoInlining)]
    private void AddBigAtSlow(int index, PyInt delta)
    {
        PyInt cur = bigValues is null ? new PyInt(entries[index].Value) : bigValues[index];
        PyInt sum = PyInt.Add(cur, delta);
        if (bigValues is null)
        {
            if (sum.TryGetInt64(out long small))
            {
                entries[index].Value = small;
                return;
            }
            PromoteToBig();
        }
        bigValues![index] = sum;
    }

    [MethodImpl(MethodImplOptions.NoInlining)]
    private void PromoteToBig()
    {
        var big = new PyInt[entries.Length];
        Entry[] es = entries;
        int n = entryCount;
        for (int i = 0; i < n; i++)
        {
            if (es[i].Key is not null)
                big[i] = new PyInt(es[i].Value);
        }
        bigValues = big;
    }

    [MethodImpl(MethodImplOptions.NoInlining)]
    private void Resize()
    {
        int newBucketLen = BucketSizeForCapacity(count + 1);
        int newEntryLen = EntryCapacityForBuckets(newBucketLen);
        int[] newBuckets = new int[newBucketLen];
        Entry[] newEntries = new Entry[newEntryLen];
        int mask = newBucketLen - 1;

        if (count == entryCount)
        {
            int n = count;
            if (n > 0)
            {
                Array.Copy(entries, newEntries, n);
                if (bigValues is not null)
                {
                    var newBig = new PyInt[newEntryLen];
                    Array.Copy(bigValues, newBig, n);
                    bigValues = newBig;
                }
                for (int i = 0; i < n; i++)
                {
                    int bucket = newEntries[i].Hash & mask;
                    newEntries[i].Next = newBuckets[bucket];
                    newBuckets[bucket] = i + 1;
                }
            }
            else if (bigValues is not null)
            {
                bigValues = new PyInt[newEntryLen];
            }
        }
        else
        {
            Entry[] oldEntries = entries;
            PyInt[]? oldBig = bigValues;
            PyInt[]? newBig = oldBig is not null ? new PyInt[newEntryLen] : null;
            int dst = 0;
            int n = entryCount;
            for (int i = 0; i < n; i++)
            {
                if (oldEntries[i].Key is null) continue;
                newEntries[dst] = oldEntries[i];
                if (newBig is not null)
                    newBig[dst] = oldBig![i];
                int bucket = newEntries[dst].Hash & mask;
                newEntries[dst].Next = newBuckets[bucket];
                newBuckets[bucket] = dst + 1;
                dst++;
            }
            entryCount = dst;
            bigValues = newBig;
        }

        buckets = newBuckets;
        entries = newEntries;
    }

    internal bool TryGetPyInt(string key, out PyInt value)
    {
        int idx = FindIndexCore(key);
        if (idx < 0)
        {
            value = default;
            return false;
        }
        value = bigValues is null ? new PyInt(entries[idx].Value) : bigValues[idx];
        return true;
    }

    internal bool TryGetBoxed(string key, out object? value)
    {
        int idx = FindIndexCore(key);
        if (idx < 0)
        {
            value = null;
            return false;
        }
        value = bigValues is null ? PyInt.Box(entries[idx].Value) : PyInt.Box(bigValues[idx]);
        return true;
    }

    internal void SetBoxed(object? key, object? value) =>
        SetPyIntCore((string)key!, PyInt.FromObject(value!));

    internal object? SetDefaultBoxed(object? key, object? defaultValue)
    {
        string s = (string)key!;
        int idx = FindIndexCore(s);
        if (idx >= 0)
            return bigValues is null ? PyInt.Box(entries[idx].Value) : PyInt.Box(bigValues[idx]);
        SetPyIntCore(s, PyInt.FromObject(defaultValue!));
        return defaultValue;
    }

    internal bool TryPopPyInt(string key, out PyInt value)
    {
        int[] b = buckets;
        if (b.Length != 0)
        {
            int hash = key.GetHashCode();
            int bucket = hash & (b.Length - 1);
            Entry[] es = entries;
            int prev = -1;
            int i = b[bucket] - 1;
            while (i >= 0)
            {
                ref Entry e = ref es[i];
                if (e.Hash == hash && string.Equals(e.Key, key, StringComparison.Ordinal))
                {
                    if (prev < 0)
                        b[bucket] = e.Next;
                    else
                        es[prev].Next = e.Next;
                    value = bigValues is null ? new PyInt(e.Value) : bigValues[i];
                    e.Key = null;
                    e.Value = 0;
                    e.Next = 0;
                    if (bigValues is not null)
                        bigValues[i] = default;
                    InvalidateAsciiIntCache();
                    count--;
                    if (count == 0)
                        entryCount = 0;
                    sizeVersion++;
                    return true;
                }
                prev = i;
                i = e.Next - 1;
            }
        }
        value = default;
        return false;
    }

    internal bool TryPopBoxed(string key, out object? value)
    {
        if (TryPopPyInt(key, out PyInt pi))
        {
            value = PyInt.Box(pi);
            return true;
        }
        value = null;
        return false;
    }

    public StrIntMap Copy()
    {
        if (count == 0) return new StrIntMap();
        if (count == entryCount)
        {
            var copy = new StrIntMap
            {
                buckets = (int[])buckets.Clone(),
                entries = (Entry[])entries.Clone(),
                bigValues = bigValues is not null ? (PyInt[])bigValues.Clone() : null,
                count = count,
                entryCount = entryCount
            };
            return copy;
        }
        var compacted = new StrIntMap(count);
        Entry[] es = entries;
        PyInt[]? big = bigValues;
        int n = entryCount;
        for (int i = 0; i < n; i++)
        {
            string? k = es[i].Key;
            if (k is null) continue;
            if (big is null)
                compacted.SetInt64Core(k, es[i].Value);
            else
                compacted.SetPyIntCore(k, big[i]);
        }
        return compacted;
    }

    public void UpdateFrom(object other)
    {
        if (ReferenceEquals(this, other)) return;
        if (other is StrIntMap sim)
        {
            Entry[] es = sim.entries;
            PyInt[]? big = sim.bigValues;
            int n = sim.entryCount;
            for (int i = 0; i < n; i++)
            {
                string? k = es[i].Key;
                if (k is null) continue;
                if (big is null)
                    SetInt64Core(k, es[i].Value);
                else
                    SetPyIntCore(k, big[i]);
            }
            return;
        }
#if IMRE_HAS_PYDICT
        if (other is PyDict dict)
        {
            int n = dict.Count;
            for (int i = 0; i < n; i++)
            {
                var kv = dict.GetRawAt(i);
                SetPyIntCore((string)PyKeyComparer.Denormalize(kv.Key)!, PyInt.FromObject(kv.Value!));
            }
            return;
        }
#endif
        foreach (DictionaryEntry entry in (IDictionary)other)
            SetPyIntCore((string)entry.Key, PyInt.FromObject(entry.Value!));
    }

    public void Clear()
    {
        if (count == 0) return;
        InvalidateAsciiIntCache();
        Array.Clear(buckets, 0, buckets.Length);
        Array.Clear(entries, 0, entryCount);
        if (bigValues is not null)
            Array.Clear(bigValues, 0, entryCount);
        count = 0;
        entryCount = 0;
        sizeVersion++;
    }

    public bool MapEquals(StrIntMap other)
    {
        if (ReferenceEquals(this, other)) return true;
        if (count != other.count) return false;
        Entry[] es = entries;
        Entry[] oes = other.entries;
        PyInt[]? big = bigValues;
        PyInt[]? obig = other.bigValues;
        int n = entryCount;
        for (int i = 0; i < n; i++)
        {
            string? k = es[i].Key;
            if (k is null) continue;
            int j = other.FindIndexWithHash(k, es[i].Hash);
            if (j < 0) return false;
            if (big is null && obig is null)
            {
                if (es[i].Value != oes[j].Value) return false;
            }
            else
            {
                PyInt a = big is null ? new PyInt(es[i].Value) : big[i];
                PyInt b = obig is null ? new PyInt(oes[j].Value) : obig[j];
                if (!PyInt.Eq(a, b)) return false;
            }
        }
        return true;
    }

#if IMRE_HAS_PYDICT
    public bool DictEquals(PyDict other)
    {
        if (count != other.Count) return false;
        Entry[] es = entries;
        PyInt[]? big = bigValues;
        int n = entryCount;
        for (int i = 0; i < n; i++)
        {
            string? k = es[i].Key;
            if (k is null) continue;
            if (!other.TryGet(k, out object? otherVal)) return false;
            if (otherVal is PyInt pi)
            {
                if (big is null)
                {
                    if (!pi.TryGetInt64(out long ov) || es[i].Value != ov) return false;
                }
                else if (!PyInt.Eq(big[i], pi))
                {
                    return false;
                }
            }
            else
            {
                PyInt a = big is null ? new PyInt(es[i].Value) : big[i];
                if (!Runtime.EqValue(PyInt.Box(a), otherVal)) return false;
            }
        }
        return true;
    }
#endif

#if IMRE_HAS_PYSET
    internal void CopyKeysTo(PySet target)
    {
        if (count == 0) return;
        target.EnsureCapacity(target.Count + count);
        Entry[] es = entries;
        int n = entryCount;
        if (count == n)
        {
            for (int i = 0; i < n; i++)
                target.AddNormalized(es[i].Key!);
        }
        else
        {
            for (int i = 0; i < n; i++)
            {
                if (es[i].Key is { } k)
                    target.AddNormalized(k);
            }
        }
    }
#endif

#if IMRE_HAS_PYDICT
    internal void CopyEntriesTo(PyDict target)
    {
        Entry[] es = entries;
        PyInt[]? big = bigValues;
        int n = entryCount;
        for (int i = 0; i < n; i++)
        {
            string? k = es[i].Key;
            if (k is null) continue;
            target.Set(k, big is null ? PyInt.Box(es[i].Value) : PyInt.Box(big[i]));
        }
    }
#endif

#if IMRE_HAS_PYSET
    internal void IntersectKeysInto(PySet result, object right)
    {
        Entry[] es = entries;
        int n = entryCount;
        for (int i = 0; i < n; i++)
        {
            string? k = es[i].Key;
            if (k is not null && Runtime.ContainsNormalizedKey(right, k))
                result.AddNormalized(k);
        }
    }

    internal void DifferenceKeysInto(PySet result, object right)
    {
        Entry[] es = entries;
        int n = entryCount;
        for (int i = 0; i < n; i++)
        {
            string? k = es[i].Key;
            if (k is not null && !Runtime.ContainsNormalizedKey(right, k))
                result.AddNormalized(k);
        }
    }
#endif

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    internal bool TryReadEntryAt(ref int index, out string key, out PyInt value)
    {
        int i = index;
        int n = entryCount;
        Entry[] es = entries;
        if (count == n)
        {
            if (i >= n)
            {
                key = string.Empty;
                value = default;
                return false;
            }
            ref Entry e = ref es[i];
            index = i + 1;
            key = e.Key!;
            value = bigValues is null ? new PyInt(e.Value) : bigValues[i];
            return true;
        }
        return TryReadEntryAtSparse(ref index, out key, out value);
    }

    [MethodImpl(MethodImplOptions.NoInlining)]
    private bool TryReadEntryAtSparse(ref int index, out string key, out PyInt value)
    {
        int i = index;
        int n = entryCount;
        Entry[] es = entries;
        while (i < n)
        {
            string? k = es[i].Key;
            if (k is not null)
            {
                index = i + 1;
                key = k;
                value = bigValues is null ? new PyInt(es[i].Value) : bigValues[i];
                return true;
            }
            i++;
        }
        index = n;
        key = string.Empty;
        value = default;
        return false;
    }

#if IMRE_HAS_DICT_GATHER
    internal AsciiIntCache GetAsciiIntCache() =>
        asciiIntCache ?? BuildAsciiIntCache();

    [MethodImpl(MethodImplOptions.NoInlining)]
    private AsciiIntCache BuildAsciiIntCache()
    {
        var cache = new AsciiIntCache();
        Entry[] es = entries;
        PyInt[]? big = bigValues;
        int n = entryCount;
        for (int i = 0; i < n; i++)
        {
            string? key = es[i].Key;
            if (key is not null && key.Length == 1 && key[0] < 128)
            {
                char ch = key[0];
                if (big is null)
                {
                    long v = es[i].Value;
                    cache.Values[ch] = v;
                    cache.State[ch] = 1;
                    cache.Raw[ch] = PyInt.Box(v);
                }
                else
                {
                    PyInt pi = big[i];
                    cache.Raw[ch] = PyInt.Box(pi);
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
        }
        asciiIntCache = cache;
        return cache;
    }
#endif

    // --- IDictionary / ICollection / IEnumerable compatibility ---

    public ICollection Keys
    {
        get
        {
            var result = new List<object?>(count);
            Entry[] es = entries;
            int n = entryCount;
            for (int i = 0; i < n; i++)
                if (es[i].Key is { } k)
                    result.Add(k);
            return result;
        }
    }

    public ICollection Values
    {
        get
        {
            var result = new List<object?>(count);
            Entry[] es = entries;
            PyInt[]? big = bigValues;
            int n = entryCount;
            for (int i = 0; i < n; i++)
            {
                if (es[i].Key is null) continue;
                result.Add(big is null ? PyInt.Box(es[i].Value) : PyInt.Box(big[i]));
            }
            return result;
        }
    }

    public object? this[object key]
    {
        get
        {
            if (key is string s && TryGetBoxed(s, out object? val))
                return val;
            throw new KeyNotFoundException(key?.ToString());
        }
        set => SetBoxed(key, value);
    }

    public bool Contains(object key) => key is string s && FindIndexCore(s) >= 0;

    public void Add(object key, object? value)
    {
        string s = (string)key;
        if (FindIndexCore(s) >= 0)
            throw new ArgumentException("An item with the same key has already been added.");
        SetPyIntCore(s, PyInt.FromObject(value!));
    }

    public void Remove(object key)
    {
        if (key is string s)
            TryPopPyInt(s, out _);
    }

    public void CopyTo(Array array, int index)
    {
        Entry[] es = entries;
        PyInt[]? big = bigValues;
        int n = entryCount;
        for (int i = 0; i < n; i++)
        {
            string? k = es[i].Key;
            if (k is null) continue;
            object val = big is null ? PyInt.Box(es[i].Value) : PyInt.Box(big[i]);
            array.SetValue(new DictionaryEntry(k, val), index++);
        }
    }

    public IDictionaryEnumerator GetEnumerator() => new StrIntMapDictionaryEnumerator(this);
    IEnumerator IEnumerable.GetEnumerator() => new StrIntMapDictionaryEnumerator(this);

    private sealed class StrIntMapDictionaryEnumerator : IDictionaryEnumerator
    {
        private readonly StrIntMap map;
        private int index;
        private string? currentKey;
        private PyInt currentValue;

        public StrIntMapDictionaryEnumerator(StrIntMap map) => this.map = map;

        public bool MoveNext()
        {
            if (map.TryReadEntryAt(ref index, out string k, out PyInt v))
            {
                currentKey = k;
                currentValue = v;
                return true;
            }
            currentKey = null;
            return false;
        }

        public void Reset()
        {
            index = 0;
            currentKey = null;
        }

        public DictionaryEntry Entry => new(currentKey!, PyInt.Box(currentValue));
        public object Key => currentKey!;
        public object? Value => PyInt.Box(currentValue);
        public object Current => Entry;
    }
}

public sealed class StrIntMapIterator
{
    private readonly StrIntMap map;
    private readonly int expectedVersion;
    private int index;
    private bool exhausted;

    public string CurrentKey = string.Empty;
    public PyInt CurrentValue;

    public StrIntMapIterator(StrIntMap map)
    {
        this.map = map;
        expectedVersion = map.SizeVersion;
    }

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public object? NextKey()
    {
        if (exhausted) return Runtime.StopSentinel;
        if (map.SizeVersion != expectedVersion)
        {
            exhausted = true;
            return Runtime.DictSizeChanged();
        }
        if (!map.TryReadEntryAt(ref index, out string key, out _))
        {
            exhausted = true;
            return Runtime.StopSentinel;
        }
        return key;
    }

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public object? NextPair()
    {
        if (exhausted) return null;
        if (map.SizeVersion != expectedVersion)
        {
            exhausted = true;
            return Runtime.DictSizeChanged();
        }
        if (!map.TryReadEntryAt(ref index, out CurrentKey, out CurrentValue))
        {
            exhausted = true;
            return null;
        }
        return this;
    }
}
