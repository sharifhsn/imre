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

public class Instance(string className)
{
    private volatile Dictionary<string, object?>? fields;

    public string ClassName { get; } = className;
    public Dictionary<string, object?> Fields
    {
        get
        {
            if (fields is { } existing)
                return existing;
            lock (this)
            {
                if (fields is { } initialized)
                    return initialized;

                // Keep the public mutable map as the source of truth if it is accessed.
                var named = new Dictionary<string, object?>();
                PopulateFields(named);
                fields = named;
                return named;
            }
        }
    }

    public virtual void PopulateFields(object map) { }

    public static void AddField(object map, string name, object? value) =>
        ((Dictionary<string, object?>)map)[name] = value;
}

internal sealed class IndexedInstance : Instance
{
    internal static readonly object Unset = new();
    internal RecordShape Shape { get; }
    internal object?[]? Indexed { get; private set; }

    internal IndexedInstance(RecordShape shape) : base(shape.ClassName)
    {
        Shape = shape;
        Indexed = new object?[shape.Names.Length];
        Array.Fill(Indexed, Unset);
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
