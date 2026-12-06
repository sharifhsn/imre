using System.Collections;
using System.Globalization;
using System.Numerics;
using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using System.Text;

namespace Imre.Managed;

public sealed class PyByteArray : ICollection, IEnumerable
{
    private readonly List<byte> data = new();

    public static PyByteArray New() => new();

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static long Length(PyByteArray ba) => ba.data.Count;

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static bool ToBool(PyByteArray ba) => ba.data.Count != 0;

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static long GetSmallInBounds(PyByteArray ba, long index) => ba.data[(int)index];

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public static object? AppendInt64(PyByteArray ba, long value)
    {
        if ((ulong)value > 255)
            return Runtime.Fail("ValueError", "byte must be in range(0, 256)");
        ba.data.Add((byte)value);
        return null;
    }

    public static void ReverseInPlace(PyByteArray ba) => ba.data.Reverse();

    public int Count => data.Count;
    public bool IsSynchronized => false;
    public object SyncRoot => ((ICollection)data).SyncRoot;
    public byte this[int index] { get => data[index]; set => data[index] = value; }
    public ReadOnlySpan<byte> AsSpan() => CollectionsMarshal.AsSpan(data);
    public void Add(byte value) => data.Add(value);
    public void AddRange(ReadOnlySpan<byte> bytes) => data.AddRange(bytes);
    public void ExtendSelf()
    {
        int len = data.Count;
        if (len == 0) return;
        data.EnsureCapacity(checked(len * 2));
        for (int i = 0; i < len; i++)
            data.Add(data[i]);
    }
    public void Reverse() => data.Reverse();
    public byte[] ToArray() => data.ToArray();
    public void CopyTo(Array array, int index) => ((ICollection)data).CopyTo(array, index);
    public IEnumerator GetEnumerator() => data.GetEnumerator();
}

internal sealed class StringCursor
{
    private readonly string text;
    private int index;
    private byte[]? utf8;
    private int byteIndex;

    public StringCursor(string text) => this.text = text;

    public string? NextString()
    {
        if (index >= text.Length) return null;
        char ch = text[index];
        if (!char.IsSurrogate(ch))
        {
            index++;
            return ch < 128 ? Runtime.AsciiCharString(ch) : char.ToString(ch);
        }
        if (Rune.DecodeFromUtf16(text.AsSpan(index), out Rune rune, out int consumed) == System.Buffers.OperationStatus.Done)
        {
            index += consumed;
            return rune.ToString();
        }
        index++;
        return char.ToString(ch);
    }

    public int NextCodePoint()
    {
        if (index >= text.Length) return -1;
        char ch = text[index];
        if (!char.IsSurrogate(ch))
        {
            index++;
            return ch;
        }
        if (Rune.DecodeFromUtf16(text.AsSpan(index), out Rune rune, out int consumed) == System.Buffers.OperationStatus.Done)
        {
            index += consumed;
            return rune.Value;
        }
        index++;
        return ch;
    }

    public int NextByte()
    {
        utf8 ??= Encoding.UTF8.GetBytes(text);
        return byteIndex < utf8.Length ? utf8[byteIndex++] : -1;
    }
}
