using System.Text;
using System.Collections;
using System.Globalization;
using System.Numerics;

namespace Imre.Managed;

// Fixed graph methods use boxed BigInteger, bool, string, lists, records and null for None.
// A Failure is a separate result channel. An ExceptionValue can also be used as a Python value.
public sealed record ExceptionValue(string Kind, string Message, object? Cause = null, bool Suppressed = false);
public sealed record Failure(ExceptionValue Error);
internal sealed class RecordShape(string className, string[] names)
{
    public string ClassName { get; } = className;
    public string[] Names { get; } = names;
}

public sealed class Instance(string className)
{
    internal static readonly object Unset = new();
    internal RecordShape? Shape { get; }
    internal object?[]? Indexed { get; private set; }
    private volatile Dictionary<string, object?>? fields;

    internal Instance(RecordShape shape) : this(shape.ClassName)
    {
        Shape = shape;
        Indexed = new object?[shape.Names.Length];
        Array.Fill(Indexed, Unset);
    }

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
                if (Indexed is { } values && Shape is { } shape)
                {
                    for (int i = 0; i < values.Length; i++)
                        if (!ReferenceEquals(values[i], Unset))
                            named.Add(shape.Names[i], values[i]);
                    Indexed = null;
                }
                fields = named;
                return named;
            }
        }
    }
}
public static partial class Runtime
{
    public static object? None() => null;
    public static object Text(string value) => value;
    public static object Integer(string value) => BigInteger.Parse(value, CultureInfo.InvariantCulture);
    // Keep the boxed ABI while sharing Python's two boolean values.
    private static readonly object True = true;
    private static readonly object False = false;
    public static object Boolean(bool value) => value ? True : False;
    public static object RecordLayout(string className, string fields) =>
        new RecordShape(className, fields.Length == 0 ? Array.Empty<string>() : fields.Split('\0'));
    public static object RecordWithLayout(object layout) => new Instance((RecordShape)layout);
    public static object? FieldAt(object record, object layout, int slot)
    {
        var instance = (Instance)record;
        var shape = (RecordShape)layout;
        if (ReferenceEquals(instance.Shape, shape) && instance.Indexed is { } values)
        {
            object? value = values[slot];
            if (!ReferenceEquals(value, Instance.Unset))
                return value;
            throw new KeyNotFoundException(shape.Names[slot]);
        }
        return instance.Fields[shape.Names[slot]];
    }
    public static object? SetFieldAt(object record, object layout, int slot, object? value)
    {
        var instance = (Instance)record;
        var shape = (RecordShape)layout;
        if (ReferenceEquals(instance.Shape, shape) && instance.Indexed is { } values)
            values[slot] = value;
        else
            instance.Fields[shape.Names[slot]] = value;
        return null;
    }
    public static object Record(string name) => new Instance(name);
    public static object? Field(object record, object name) => ((Instance)record).Fields[(string)name];
    public static object? SetField(object record, object name, object? value)
    {
        ((Instance)record).Fields[(string)name] = value;
        return null;
    }
    public static object NewList() => new List<object?>();
    public static object? Append(object list, object? item) { ((IList)list).Add(item); return null; }

    public static bool IsFailure(object? value) => value is Failure;
    public static object Exception(object kind, object message) => new ExceptionValue((string)kind,(string)message);
    public static object Raise(object error, object? cause) => new Failure((ExceptionValue)error);
    public static object RaiseFrom(object error, object? cause) => new Failure(((ExceptionValue)error) with { Cause = cause, Suppressed = true });
    public static object? Cause(object error) => ((ExceptionValue)error).Cause;
    public static bool SuppressedValue(object error) => ((ExceptionValue)error).Suppressed;
    public static object Suppressed(object error) => Boolean(SuppressedValue(error));
    public static bool IsExceptionValue(object? error, object kind) => error is ExceptionValue && Matches(error, kind);
    public static object IsException(object? error, object kind) => Boolean(IsExceptionValue(error, kind));
    public static object Reraise(object error) => new Failure((ExceptionValue)error);
    public static object ErrorOf(object failure) => ((Failure)failure).Error;
    public static bool Matches(object error, object kind)
    {
        string actual = ((ExceptionValue)error).Kind;
        string expected = (string)kind;
        return actual == expected || expected is "Exception" or "BaseException"
            || (actual == "UnicodeDecodeError" && expected is "ValueError" or "UnicodeError");
    }
    private static Failure Fail(string kind, string message) => new(new ExceptionValue(kind,message));
    public static bool Truth(object? x) => x switch {
        null => false, bool b => b, BigInteger i => !i.IsZero, string s => s.Length != 0,
        ICollection a => a.Count != 0, _ => true
    };
    public static object Not(object? x) => Boolean(!Truth(x));
    public static object Neg(object x) => -(BigInteger)x;
    public static object Add(object a, object b) => a is string s ? s + (string)b : (BigInteger)a + (BigInteger)b;
    public static object Sub(object a, object b) => (BigInteger)a - (BigInteger)b;
    public static object Mul(object a, object b) => (BigInteger)a * (BigInteger)b;
    public static object FloorDiv(object a, object b) => Divide((BigInteger)a,(BigInteger)b,false);
    public static object Mod(object a, object b) => Divide((BigInteger)a,(BigInteger)b,true);
    private static object Divide(BigInteger a, BigInteger b, bool remainder)
    {
        if (b.IsZero) return Fail("ZeroDivisionError","integer division or modulo by zero");
        var q = BigInteger.DivRem(a,b,out var r);
        if (r.Sign != 0 && r.Sign != b.Sign) { q--; r += b; }
        return remainder ? r : q;
    }
    public static bool EqValue(object? a, object? b) => Equals(a, b);
    public static object Eq(object? a, object? b) => Boolean(EqValue(a, b));
    public static object Ne(object? a, object? b) => Boolean(!EqValue(a, b));
    public static object Lt(object a, object b) => Boolean((BigInteger)a < (BigInteger)b);
    public static object Le(object a, object b) => Boolean((BigInteger)a <= (BigInteger)b);
    public static object Gt(object a, object b) => Boolean((BigInteger)a > (BigInteger)b);
    public static object Ge(object a, object b) => Boolean((BigInteger)a >= (BigInteger)b);
    private static int Length(object seq)
    {
        if (seq is not string text)
            return ((ICollection)seq).Count;
        return Ascii.IsValid(text) ? text.Length : text.EnumerateRunes().Count();
    }
    public static long LengthValue(object seq) => Length(seq);
    public static object Len(object seq) => new BigInteger(Length(seq));
    public static object? GetSmallInBounds(object seq, long index) =>
        seq is List<object?> list ? list[(int)index] : ((IList)seq)[(int)index];
    public static object? GetInBounds(object seq, BigInteger index) => ((IList)seq)[(int)index];
    public static object? Get(object seq, object index) => GetAt(seq, (BigInteger)index);
    public static object? GetAt(object seq, BigInteger i)
    {
        int length = Length(seq);
        if (i.Sign < 0) i += length;
        if (i.Sign < 0 || i >= length) return Fail("IndexError", seq is string ? "string index out of range" : "list index out of range");
        return seq is string s ? s.EnumerateRunes().ElementAt((int)i).ToString() : ((IList)seq)[(int)i];
    }
}
