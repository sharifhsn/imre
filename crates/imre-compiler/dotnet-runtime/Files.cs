using System.Text;

namespace Imre.Managed;
public static partial class Runtime
{
    // Host startup supplies the Python argv, including the logical entry filename.
    public static List<object?> Arguments { get; set; } = new();
    public static object Argv() => Arguments;
    public static void StartProgram()
    {
        Arguments = Environment.GetCommandLineArgs().Cast<object?>().ToList();
    }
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
    public static object Split(object text)
    {
        var input = (string)text;
        var fields = new List<object?>();
        int start = 0;
        while (start < input.Length)
        {
            if (IsSplitSpace(input[start]))
            {
                start++;
                continue;
            }
            int end = start + 1;
            while (end < input.Length && !IsSplitSpace(input[end]))
                end++;
            fields.Add(input[start..end]);
            start = end;
        }
        return fields;
    }
    internal static bool IsSplitSpace(char ch) => char.IsWhiteSpace(ch) || ch is >= '\u001c' and <= '\u001f';

    public static object SplitLines(object text)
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
    private static readonly UTF8Encoding Utf8 = new(false,true);
    private static object? Io(Func<object?> action) {
        try { return action(); }
        catch(DecoderFallbackException e) { return Fail("UnicodeDecodeError",e.Message); }
        catch(IOException e) { return Fail("OSError",e.Message); }
        catch(UnauthorizedAccessException e) { return Fail("OSError",e.Message); }
        catch(ArgumentException e) { return Fail("ValueError",e.Message); }
    }
    private static object Open(object path, object encoding, bool write) => Io(()=>{
        if (!string.Equals((string)encoding,"utf-8",StringComparison.OrdinalIgnoreCase))
            return Fail("LookupError","unsupported encoding");
        if ((string)path == "") return Fail("OSError","empty file name");
        return write ? (object)new StreamWriter((string)path,false,Utf8) :
            new StreamReader((string)path,Utf8,detectEncodingFromByteOrderMarks:false);
    })!;
    public static object? OpenBytesRead(object path) => Io(()=>File.OpenRead((string)path));
    public static object? OpenBytesWrite(object path) => Io(()=>File.Create((string)path));
    public static object? ReadBytes(object stream) => Io(()=>{
        using var data = new MemoryStream();
        ((Stream)stream).CopyTo(data);
        return data.ToArray();
    });
    public static object? WriteBytes(object stream, object payload) => Io(()=>{
        var data=(byte[])payload;
        ((Stream)stream).Write(data);
        return new PyInt(data.Length);
    });
    public static object Encode(object text) => Utf8.GetBytes((string)text);
    public static object BytesValidateUtf8(object payload)
    {
        var bytes = (byte[])payload;
        return System.Text.Unicode.Utf8.IsValid(bytes) ? bytes : DecodeUtf8Error(bytes);
    }
    public static object Decode(object payload)
    {
        var bytes = (byte[])payload;
        try { return Utf8.GetString(bytes); }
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
    public static object OpenRead(object path,object encoding) => Open(path,encoding,false);
    public static object OpenWrite(object path,object encoding) => Open(path,encoding,true);
    public static object? Enter(object stream) => null;
    public static object? Close(object stream) => Io(()=>{ ((IDisposable)stream).Dispose(); return null; });
    public static object? Flush(object stream) => Io(()=>{ ((StreamWriter)stream).Flush(); return null; });
    public static object? Read(object stream) => Io(()=>((StreamReader)stream).ReadToEnd().Replace("\r\n","\n").Replace('\r','\n'));
    public static object? Write(object stream, object text) => Io(()=>{((StreamWriter)stream).Write((string)text);return Len(text);});
}
