using System.Collections;
using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using System.Text;

namespace Imre.Managed;

public sealed class PySet : ICollection, IEnumerable
{
    private readonly HashSet<object> items;
    private int version;

    public PySet() => items = new HashSet<object>(PyKeyComparer.Instance);
    public PySet(int capacity) => items = new HashSet<object>(capacity, PyKeyComparer.Instance);

    public static PySet New() => new();

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static long Length(PySet set) => set.items.Count;

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static bool ToBool(PySet set) => set.items.Count != 0;

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static void AddItem(PySet set, object? item) => set.Add(item);

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static void DiscardItem(PySet set, object? item) => set.Discard(item);

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static bool ContainsItem(PySet set, object? item) => set.Contains(item);

    public static void ClearItems(PySet set)
    {
        if (set.items.Count == 0) return;
        set.items.Clear();
        set.version++;
    }

    public static object Iter(PySet set) => new PySetIterator(set);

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
#if IMRE_HAS_PYDICT
        if (source is PyDict dict)
        {
            dict.CopyKeysTo(this);
            return;
        }
#endif
#if IMRE_HAS_STRINTMAP
        if (source is StrIntMap sim)
        {
            sim.CopyKeysTo(this);
            return;
        }
#endif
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
