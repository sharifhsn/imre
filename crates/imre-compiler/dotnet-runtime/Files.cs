using System.Globalization;
using System.Runtime.CompilerServices;
using System.Text;

namespace Imre.Managed;
public static partial class Runtime
{
#if IMRE_HAS_ARGV
    private static List<object?>? arguments;
    // Host startup supplies the Python argv, including the logical entry filename.
    public static List<object?> Arguments
    {
        get => arguments ??= new List<object?>(Environment.GetCommandLineArgs());
        set => arguments = value;
    }
    public static List<object?> Argv() => Arguments;
#endif
    public static void StartProgram() { }
    public static int FinishProgram(object? result)
    {
        if (result is Failure failure)
        {
            Console.Error.WriteLine($"{failure.Error.Kind}: {failure.Error.Message}");
            return 1;
        }
        return 0;
    }
    public static object? Print(object? value) { Console.WriteLine(Stringify(value)); return null; }
#if IMRE_HAS_INPUT
    public static object Input()
    {
        string? line = Console.In.ReadLine();
        if (line is null) return Fail("EOFError", "EOF when reading a line");
        return line;
    }
    public static object InputPrompt(object? prompt)
    {
        if (prompt is not null)
        {
            Console.Out.Write(Stringify(prompt));
            Console.Out.Flush();
        }
        return Input();
    }
#endif
#if IMRE_HAS_SPLIT
    public static List<object?> Split(object text)
    {
        var input = (string)text;
        var fields = new List<object?>(4);
        int start = 0;
        int len = input.Length;
        while (start < len)
        {
            if (IsSplitSpace(input[start]))
            {
                start++;
                continue;
            }
            int end = start + 1;
            while (end < len && !IsSplitSpace(input[end]))
                end++;
            fields.Add(input.Substring(start, end - start));
            start = end;
        }
        return fields;
    }
    public static long SplitTextLen(object text)
    {
        string input = (string)text;
        int len = input.Length;
        int pos = 0;
        long count = 0;
        while (pos < len)
        {
            while (pos < len && IsSplitSpace(input[pos]))
                pos++;
            if (pos >= len) break;
            count++;
            pos++;
            while (pos < len && !IsSplitSpace(input[pos]))
                pos++;
        }
        return count;
    }
    private static bool TryFindSplitField(string input, int index, out int fieldStart, out int fieldEnd)
    {
        int len = input.Length;
        int pos = 0;
        int current = 0;
        while (pos < len)
        {
            while (pos < len && IsSplitSpace(input[pos]))
                pos++;
            if (pos >= len) break;
            int start = pos;
            pos++;
            while (pos < len && !IsSplitSpace(input[pos]))
                pos++;
            if (current == index)
            {
                fieldStart = start;
                fieldEnd = pos;
                return true;
            }
            current++;
        }
        fieldStart = 0;
        fieldEnd = 0;
        return false;
    }
    public static object SplitTextField(object text, int index)
    {
        string input = (string)text;
        if (!TryFindSplitField(input, index, out int start, out int end))
            return Fail("IndexError", "list index out of range");
        return input.Substring(start, end - start);
    }
    public static object SplitIntField(object text, int index)
    {
        string input = (string)text;
        if (!TryFindSplitField(input, index, out int start, out int end))
            return Fail("IndexError", "list index out of range");
        int len = end - start;
        if (len > 0 && len <= 18)
        {
            int i = start;
            bool negative = false;
            char first = input[i];
            if (first == '-') { negative = true; i++; }
            else if (first == '+') { i++; }
            if (i < end)
            {
                long acc = 0;
                bool clean = true;
                for (; i < end; i++)
                {
                    uint d = (uint)(input[i] - '0');
                    if (d > 9) { clean = false; break; }
                    acc = acc * 10 + d;
                }
                if (clean)
                    return PyInt.Box(negative ? -acc : acc);
            }
        }
        return ToInt(input.Substring(start, len));
    }
#endif
    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    internal static bool IsSplitSpace(char ch) =>
        ch == ' ' || (ch <= ' ' ? (ch >= '\t' && ch <= '\r') || ch >= '\u001c' : ch >= '\u0080' && char.IsWhiteSpace(ch));

#if IMRE_HAS_SPLIT
    public static List<object?> SplitLines(object text)
    {
        var input = (string)text;
        var lines = new List<object?>();
        int start = 0;
        for (int end = 0; end < input.Length; end++)
        {
            char ch = input[end];
            if (ch is not ('\r' or '\n' or '\v' or '\f' or >= '\u001c' and <= '\u001e' or '\u0085' or '\u2028' or '\u2029'))
                continue;

            lines.Add(input[start..end]);
            if (ch == '\r' && end + 1 < input.Length && input[end + 1] == '\n')
                end++;
            start = end + 1;
        }
        if (start < input.Length)
            lines.Add(input[start..]);
        return lines;
    }
#endif
#if IMRE_HAS_TEXT_IO || IMRE_HAS_UTF8_CODEC
    private static class Utf8Holder
    {
        internal static readonly UTF8Encoding Encoding = new(false, true);
    }
#endif
#if IMRE_HAS_TEXT_IO || IMRE_HAS_BYTES_IO
    private const int IoBufferSize = 8192;

    [MethodImpl(MethodImplOptions.NoInlining)]
    private static bool TryMapIoError(Exception e, out Failure? failure)
    {
        failure = e switch
        {
            DecoderFallbackException => Fail("UnicodeDecodeError", e.Message),
            IOException => Fail("OSError", e.Message),
            UnauthorizedAccessException => Fail("OSError", e.Message),
            ArgumentException => Fail("ValueError", e.Message),
            _ => null
        };
        return failure is not null;
    }
#endif

#if IMRE_HAS_TEXT_IO
    private static object Open(object path, object encoding, bool write)
    {
        try
        {
            if (!string.Equals((string)encoding, "utf-8", StringComparison.OrdinalIgnoreCase))
                return Fail("LookupError", "unsupported encoding");
            string filePath = (string)path;
            if (filePath.Length == 0)
                return Fail("OSError", "empty file name");
            return write
                ? new StreamWriter(filePath, false, Utf8Holder.Encoding, IoBufferSize)
                : new StreamReader(filePath, Utf8Holder.Encoding, detectEncodingFromByteOrderMarks: false, bufferSize: IoBufferSize);
        }
        catch (Exception e) when (TryMapIoError(e, out Failure? failure))
        {
            return failure!;
        }
    }
#endif

#if IMRE_HAS_BYTES_IO
    public static object? OpenBytesRead(object path)
    {
        try { return File.OpenRead((string)path); }
        catch (Exception e) when (TryMapIoError(e, out Failure? failure)) { return failure; }
    }

    public static object? OpenBytesWrite(object path)
    {
        try { return File.Create((string)path); }
        catch (Exception e) when (TryMapIoError(e, out Failure? failure)) { return failure; }
    }

    public static object? ReadBytes(object stream)
    {
        try
        {
            using var data = new MemoryStream();
            ((Stream)stream).CopyTo(data);
            return data.ToArray();
        }
        catch (Exception e) when (TryMapIoError(e, out Failure? failure)) { return failure; }
    }

    public static object? WriteBytes(object stream, object payload)
    {
        try
        {
            var data = (byte[])payload;
            ((Stream)stream).Write(data);
            return PyInt.Box(data.Length);
        }
        catch (Exception e) when (TryMapIoError(e, out Failure? failure)) { return failure; }
    }
#endif
#if IMRE_HAS_UTF8_CODEC
    public static object Encode(object text) => Utf8Holder.Encoding.GetBytes((string)text);
    public static object BytesValidateUtf8(object payload)
    {
        var bytes = (byte[])payload;
        return System.Text.Unicode.Utf8.IsValid(bytes) ? bytes : DecodeUtf8Error(bytes);
    }
    public static object Decode(object payload)
    {
        var bytes = (byte[])payload;
        try { return Utf8Holder.Encoding.GetString(bytes); }
        catch (DecoderFallbackException) { return DecodeUtf8Error(bytes); }
    }
    private static Failure DecodeUtf8Error(byte[] bytes)
    {
        // Locate the first invalid scalar and its valid prefix, as Python's strict decoder does.
        int start = 0;
        while (start < bytes.Length)
        {
            if (Rune.DecodeFromUtf8(bytes.AsSpan(start), out _, out int consumed) == System.Buffers.OperationStatus.Done)
            {
                start += consumed;
                continue;
            }
            int lead = bytes[start], count = 1;
            int width = lead switch { >= 0xc2 and <= 0xdf => 2, >= 0xe0 and <= 0xef => 3, >= 0xf0 and <= 0xf4 => 4, _ => 0 };
            string reason = "invalid start byte";
            if (width != 0)
            {
                while (count < width && start + count < bytes.Length)
                {
                    int b = bytes[start + count];
                    if (b < 0x80 || b > 0xbf || count == 1 && (lead == 0xe0 && b < 0xa0 || lead == 0xed && b >= 0xa0 || lead == 0xf0 && b < 0x90 || lead == 0xf4 && b >= 0x90)) break;
                    count++;
                }
                reason = start + count == bytes.Length ? "unexpected end of data" : "invalid continuation byte";
            }
            string where = count == 1 ? $"byte 0x{lead:x2} in position {start}" : $"bytes in position {start}-{start + count - 1}";
            return Fail("UnicodeDecodeError", $"'utf-8' codec can't decode {where}: {reason}");
        }
        throw new InvalidOperationException("UTF-8 validation failed without locating an invalid sequence");
    }
#endif
#if IMRE_HAS_TEXT_IO
    public static object OpenRead(object path, object encoding) => Open(path, encoding, false);
    public static object OpenWrite(object path, object encoding) => Open(path, encoding, true);
#endif
#if IMRE_HAS_TEXT_IO || IMRE_HAS_BYTES_IO || IMRE_HAS_STREAM_CLOSE
    public static object? Enter(object stream) => null;

    public static object? Close(object stream)
    {
#if IMRE_HAS_TEXT_IO || IMRE_HAS_BYTES_IO
        try { ((IDisposable)stream).Dispose(); return null; }
        catch (Exception e) when (TryMapIoError(e, out Failure? failure)) { return failure; }
#else
        ((IDisposable)stream).Dispose();
        return null;
#endif
    }
#endif

#if IMRE_HAS_TEXT_IO
    public static object? Flush(object stream)
    {
        try { ((StreamWriter)stream).Flush(); return null; }
        catch (Exception e) when (TryMapIoError(e, out Failure? failure)) { return failure; }
    }

    public static object? Read(object stream)
    {
        try
        {
            string text = ((StreamReader)stream).ReadToEnd();
            return text.IndexOf('\r') < 0 ? text : text.Replace("\r\n", "\n").Replace('\r', '\n');
        }
        catch (Exception e) when (TryMapIoError(e, out Failure? failure)) { return failure; }
    }

    public static object? Write(object stream, object text)
    {
        try
        {
            string s = (string)text;
            ((StreamWriter)stream).Write(s);
            return Len(s);
        }
        catch (Exception e) when (TryMapIoError(e, out Failure? failure)) { return failure; }
    }

    public static object? WriteVoid(object stream, object text)
    {
        try
        {
            ((StreamWriter)stream).Write((string)text);
            return null;
        }
        catch (Exception e) when (TryMapIoError(e, out Failure? failure)) { return failure; }
    }
#endif

#if IMRE_HAS_TEXT_FORMAT_WRITERS
    public static object? WriteTextLf(object stream, object text)
    {
        try
        {
            var writer = (StreamWriter)stream;
            writer.Write((string)text);
            writer.Write('\n');
            return null;
        }
        catch (Exception e) when (TryMapIoError(e, out Failure? failure)) { return failure; }
    }

    public static object? WriteText2(object stream, object a, object b)
    {
        try
        {
            var writer = (StreamWriter)stream;
            writer.Write((string)a);
            writer.Write((string)b);
            return null;
        }
        catch (Exception e) when (TryMapIoError(e, out Failure? failure)) { return failure; }
    }

    public static object? WriteText2Lf(object stream, object a, object b)
    {
        try
        {
            var writer = (StreamWriter)stream;
            writer.Write((string)a);
            writer.Write((string)b);
            writer.Write('\n');
            return null;
        }
        catch (Exception e) when (TryMapIoError(e, out Failure? failure)) { return failure; }
    }

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    private static void WriteInt64Core(StreamWriter writer, long value)
    {
        if ((ulong)value < 10)
        {
            writer.Write((char)('0' + value));
            return;
        }
        Span<char> buf = stackalloc char[24];
        value.TryFormat(buf, out int written, default, CultureInfo.InvariantCulture);
        writer.Write(buf[..written]);
    }

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    private static void WritePyIntCore(StreamWriter writer, PyInt value)
    {
        if (value.TryGetInt64(out long small))
            WriteInt64Core(writer, small);
        else
            writer.Write(value.ToString());
    }

    public static object? WriteInt64(object stream, long value)
    {
        try
        {
            WriteInt64Core((StreamWriter)stream, value);
            return null;
        }
        catch (Exception e) when (TryMapIoError(e, out Failure? failure)) { return failure; }
    }

    public static object? WriteInt64Lf(object stream, long value)
    {
        try
        {
            var writer = (StreamWriter)stream;
            WriteInt64Core(writer, value);
            writer.Write('\n');
            return null;
        }
        catch (Exception e) when (TryMapIoError(e, out Failure? failure)) { return failure; }
    }

    public static object? WritePrefixInt64(object stream, object prefix, long value)
    {
        try
        {
            var writer = (StreamWriter)stream;
            writer.Write((string)prefix);
            WriteInt64Core(writer, value);
            return null;
        }
        catch (Exception e) when (TryMapIoError(e, out Failure? failure)) { return failure; }
    }

    public static object? WritePrefixInt64Lf(object stream, object prefix, long value)
    {
        try
        {
            var writer = (StreamWriter)stream;
            writer.Write((string)prefix);
            WriteInt64Core(writer, value);
            writer.Write('\n');
            return null;
        }
        catch (Exception e) when (TryMapIoError(e, out Failure? failure)) { return failure; }
    }

    public static object? WritePyInt(object stream, PyInt value)
    {
        try
        {
            WritePyIntCore((StreamWriter)stream, value);
            return null;
        }
        catch (Exception e) when (TryMapIoError(e, out Failure? failure)) { return failure; }
    }

    public static object? WritePyIntLf(object stream, PyInt value)
    {
        try
        {
            var writer = (StreamWriter)stream;
            WritePyIntCore(writer, value);
            writer.Write('\n');
            return null;
        }
        catch (Exception e) when (TryMapIoError(e, out Failure? failure)) { return failure; }
    }

    public static object? WritePrefixPyInt(object stream, object prefix, PyInt value)
    {
        try
        {
            var writer = (StreamWriter)stream;
            writer.Write((string)prefix);
            WritePyIntCore(writer, value);
            return null;
        }
        catch (Exception e) when (TryMapIoError(e, out Failure? failure)) { return failure; }
    }

    public static object? WritePrefixPyIntLf(object stream, object prefix, PyInt value)
    {
        try
        {
            var writer = (StreamWriter)stream;
            writer.Write((string)prefix);
            WritePyIntCore(writer, value);
            writer.Write('\n');
            return null;
        }
        catch (Exception e) when (TryMapIoError(e, out Failure? failure)) { return failure; }
    }

    public static object? WritePairII(object stream, object p0, PyInt i0, object p1, PyInt i1, object suffix)
    {
        try
        {
            var writer = (StreamWriter)stream;
            writer.Write((string)p0);
            WritePyIntCore(writer, i0);
            writer.Write((string)p1);
            WritePyIntCore(writer, i1);
            writer.Write((string)suffix);
            return null;
        }
        catch (Exception e) when (TryMapIoError(e, out Failure? failure)) { return failure; }
    }

    public static object? WritePairIT(object stream, object p0, PyInt i0, object p1, object t1, object suffix)
    {
        try
        {
            var writer = (StreamWriter)stream;
            writer.Write((string)p0);
            WritePyIntCore(writer, i0);
            writer.Write((string)p1);
            writer.Write((string)t1);
            writer.Write((string)suffix);
            return null;
        }
        catch (Exception e) when (TryMapIoError(e, out Failure? failure)) { return failure; }
    }

    public static object? WritePairTI(object stream, object p0, object t0, object p1, PyInt i1, object suffix)
    {
        try
        {
            var writer = (StreamWriter)stream;
            writer.Write((string)p0);
            writer.Write((string)t0);
            writer.Write((string)p1);
            WritePyIntCore(writer, i1);
            writer.Write((string)suffix);
            return null;
        }
        catch (Exception e) when (TryMapIoError(e, out Failure? failure)) { return failure; }
    }

    public static object? WritePairTT(object stream, object p0, object t0, object p1, object t1, object suffix)
    {
        try
        {
            var writer = (StreamWriter)stream;
            writer.Write((string)p0);
            writer.Write((string)t0);
            writer.Write((string)p1);
            writer.Write((string)t1);
            writer.Write((string)suffix);
            return null;
        }
        catch (Exception e) when (TryMapIoError(e, out Failure? failure)) { return failure; }
    }

    public static object? WriteValue(object stream, object? value)
    {
        try
        {
            var writer = (StreamWriter)stream;
            if (value is string s)
                writer.Write(s);
            else if (value is PyInt pi)
            {
                if (pi.TryGetInt64(out long small))
                    WriteInt64Core(writer, small);
                else
                    writer.Write(pi.ToString());
            }
            else
                writer.Write((string)Stringify(value));
            return null;
        }
        catch (Exception e) when (TryMapIoError(e, out Failure? failure)) { return failure; }
    }
#endif
}
