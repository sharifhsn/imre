using System.Text;
using System.Collections;
using System.Globalization;
using System.Numerics;
using System.Runtime.CompilerServices;

namespace Imre.Managed;

internal sealed class RecordShape(string className, string[] names)
{
    public string ClassName { get; } = className;
    public string[] Names { get; } = names;
}

// Base of every managed Python record. Compiled record classes carry only their typed
// field slots: the class name is a per-class virtual and the name-keyed `Fields` view is
// built on first use into a side table, so a hot record pays no per-object bookkeeping.
public class Instance
{
    private static readonly ConditionalWeakTable<Instance, Dictionary<string, object?>> SideFields = new();
    private static readonly ConditionalWeakTable<object, Dictionary<int, PyInt>> BigInts = new();

    protected Instance() { }

    public virtual string ClassName => GetType().Name;

    // A snapshot of a compiled record's typed slots (its fields stay the source of truth),
    // or the mutable source of truth for dynamically laid-out instances.
    public virtual Dictionary<string, object?> Fields
    {
        get
        {
            if (SideFields.TryGetValue(this, out var existing))
                return existing;
            lock (this)
            {
                if (SideFields.TryGetValue(this, out var initialized))
                    return initialized;
                var named = new Dictionary<string, object?>();
                PopulateFields(named);
                SideFields.Add(this, named);
                return named;
            }
        }
    }

    public virtual void PopulateFields(object map) { }

    public static void AddField(object map, string name, object? value) =>
        ((Dictionary<string, object?>)map)[name] = value;

    // An `int` record slot holds the raw Int64 value, like a native record's i64 slot.
    // `long.MinValue` marks a value kept out of line: a BigInteger, or long.MinValue itself.
    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static PyInt LoadInt(long raw, object record, int slot) =>
        raw != long.MinValue ? new PyInt(raw) : LoadBigInt(record, slot);

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static long StoreInt(PyInt value, object record, int slot) =>
        value.big is null && value.small != long.MinValue ? value.small : StoreBigInt(record, slot, value);

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static long StoreInt64(long value, object record, int slot) =>
        value != long.MinValue ? value : StoreBigInt(record, slot, new PyInt(value));

    [MethodImpl(MethodImplOptions.NoInlining)]
    private static PyInt LoadBigInt(object record, int slot)
    {
        var values = BigInts.GetOrCreateValue(record);
        lock (values)
            return values[slot];
    }

    [MethodImpl(MethodImplOptions.NoInlining)]
    private static long StoreBigInt(object record, int slot, PyInt value)
    {
        var values = BigInts.GetOrCreateValue(record);
        lock (values)
            values[slot] = value;
        return long.MinValue;
    }
}

internal sealed class NamedInstance(string className) : Instance
{
    private readonly Dictionary<string, object?> fields = new();
    public override string ClassName { get; } = className;
    public override Dictionary<string, object?> Fields => fields;
}

internal sealed class IndexedInstance : Instance
{
    internal static readonly object Unset = new();
    private volatile Dictionary<string, object?>? fields;
    internal RecordShape Shape { get; }
    internal object?[]? Indexed { get; private set; }

    internal IndexedInstance(RecordShape shape)
    {
        Shape = shape;
        Indexed = new object?[shape.Names.Length];
        Array.Fill(Indexed, Unset);
    }

    public override string ClassName => Shape.ClassName;

    public override Dictionary<string, object?> Fields
    {
        get
        {
            if (fields is { } existing)
                return existing;
            lock (this)
            {
                if (fields is { } initialized)
                    return initialized;

                // Keep the public mutable map as the source of truth once it is accessed.
                var named = new Dictionary<string, object?>();
                PopulateFields(named);
                fields = named;
                return named;
            }
        }
    }

    public override void PopulateFields(object map)
    {
        if (Indexed is { } values)
        {
            var named = (Dictionary<string, object?>)map;
            for (int i = 0; i < values.Length; i++)
                if (!ReferenceEquals(values[i], Unset))
                    named.Add(Shape.Names[i], values[i]);
            Indexed = null;
        }
    }
}
