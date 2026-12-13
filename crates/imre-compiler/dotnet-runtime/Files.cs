using System.Globalization;
using System.Runtime.CompilerServices;
using System.Text;

// Assembly-wide: every P/Invoke in Imre.Managed must stay blittable (the four in StdIo are), and
// DllImport's SetLastError is not supported under it (see StdIo.LastErrno).
[assembly: System.Runtime.CompilerServices.DisableRuntimeMarshalling]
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
    // StdIo block-buffers stdout when it is not a terminal and FinishProgram flushes it. A .NET
    // exception that escapes the program (a runtime bug, an IOException from the write itself)
    // never reaches FinishProgram, so flush on the way down, as Console's per-line flush did.
    // The event, unlike a finally block, is raised for every unhandled managed exception; a stack
    // overflow still ends the process without it.
    public static void StartProgram()
    {
        AppDomain.CurrentDomain.UnhandledException += FlushOnCrash;
        ConfigureGc();
    }

    private static void FlushOnCrash(object? sender, UnhandledExceptionEventArgs e)
    {
        try { StdIo.FlushOut(); }
        catch (Exception) { }
    }

    // Optional no-GC region ("nursery") at program start, sized per bundle by the
    // runtimeconfig properties "Imre.NurseryBytes" (total) and "Imre.NurseryLohBytes" (the part
    // the large object heap may use); off unless set. `scripts/imre-dotnet-gc-profile.py` measures a
    // representative run and writes these properties when the region pays off. Why it can: the
    // workstation GC starts with a 3 MB LOH budget, so a program whose large arrays stay live
    // (inventory: list/dict backing arrays) takes a blocking compacting gen2 early. Why it is
    // not a default: memory the region hands out is fresh (first-touch page faults, ~0.4 ms/MB
    // on Aster), where a cheap low-survival GC would have recycled warm pages. Past either
    // allowance the runtime ends the region by itself and normal generational GC resumes.
    // "Imre.GcProfile" names a file that receives this run's GC profile at exit.
    private static string? gcProfilePath;
    private static void ConfigureGc()
    {
        gcProfilePath = AppContext.GetData("Imre.GcProfile") as string;
        long total = ConfigBytes("Imre.NurseryBytes", 0);
        long loh = Math.Min(ConfigBytes("Imre.NurseryLohBytes", total), total);
        if (total <= 0)
            return;
        try { GC.TryStartNoGCRegion(total, loh); }
        catch (ArgumentOutOfRangeException) { }
        catch (InvalidOperationException) { }
    }
    [System.Runtime.CompilerServices.MethodImpl(System.Runtime.CompilerServices.MethodImplOptions.NoInlining)]
    private static void WriteGcProfile(string path)
    {
        // Before the final collection: what the program itself saw.
        long allocated = GC.GetTotalAllocatedBytes(true);
        int gen0 = GC.CollectionCount(0), gen1 = GC.CollectionCount(1), gen2 = GC.CollectionCount(2);
        double pauseMs = GC.GetTotalPauseDuration().TotalMilliseconds;
        bool inRegion = System.Runtime.GCSettings.LatencyMode == System.Runtime.GCLatencyMode.NoGCRegion;
        // A full collection now reports, per generation, everything allocated since the last
        // GC (all of it, when a large region kept the program GC-free) and what is still live.
        GC.Collect(2, GCCollectionMode.Forced, blocking: true, compacting: true);
        var info = GC.GetGCMemoryInfo(GCKind.FullBlocking);
        var g = info.GenerationInfo;
        long sohBefore = g[0].SizeBeforeBytes + g[1].SizeBeforeBytes + g[2].SizeBeforeBytes;
        var inv = System.Globalization.CultureInfo.InvariantCulture;
        File.WriteAllText(path, string.Create(inv,
            $"{{\"allocated\": {allocated}, \"gen0\": {gen0}, \"gen1\": {gen1}, \"gen2\": {gen2}, " +
            $"\"pause_ms\": {pauseMs}, \"in_region_at_exit\": {(inRegion ? "true" : "false")}, " +
            $"\"soh_since_last_gc\": {sohBefore}, \"loh_since_last_gc\": {g[3].SizeBeforeBytes}, " +
            $"\"live_bytes\": {info.HeapSizeBytes}, \"promoted_bytes\": {info.PromotedBytes}}}\n"));
    }
    // Culture-free: long.TryParse would initialise CultureInfo (ICU, ~2 ms) at startup.
    private static long ConfigBytes(string name, long fallback)
    {
        if (AppContext.GetData(name) is not string text || text.Length == 0)
            return fallback;
        long value = 0;
        foreach (char c in text)
        {
            if (c < '0' || c > '9' || value > (long.MaxValue - 9) / 10)
                return fallback;
            value = value * 10 + (c - '0');
        }
        return value;
    }

    /// For a host that runs several programs in one process (with Imre.NoFastExit set): clears
    /// buffered standard-stream state and installs the next program's argv.
    public static void ResetHostedRun(List<object?>? argv)
    {
        StdIo.Reset();
#if IMRE_HAS_ARGV
        arguments = argv;
#endif
    }
    public static int FinishProgram(object? result)
    {
        if (gcProfilePath is not null)
            WriteGcProfile(gcProfilePath);
        StdIo.FlushOut();
        int status = 0;
        if (result is Failure failure)
            status = ReportFailure(failure);
        FastExit(status);
        return status;
    }

    // Separate and never inlined: the JIT resolves every member a method references when it
    // compiles it, so a Console reference here would load System.Console.dll on every exit.
    [System.Runtime.CompilerServices.MethodImpl(System.Runtime.CompilerServices.MethodImplOptions.NoInlining)]
    private static int ReportFailure(Failure failure)
    {
        Console.Error.WriteLine($"{failure.Error.Kind}: {failure.Error.Message}");
        return 1;
    }

    // The program's output is flushed and Imre registers no ProcessExit work, so end the process
    // here instead of running CoreCLR shutdown (finalizer-thread handoff, EventPipe/diagnostics
    // teardown). A host that loads programs in-process sets Imre.NoFastExit.
    private static void FastExit(int status)
    {
        if (AppContext.TryGetSwitch("Imre.NoFastExit", out bool keep) && keep) return;
        if (OperatingSystem.IsWindows()) return;
        StdIo.Exit(status);
    }
    public static object? Print(object? value) { StdIo.WriteLine((string)Stringify(value)); return null; }
#if IMRE_HAS_INPUT
    public static object Input()
    {
        StdIo.FlushOut();
        string? line = StdIo.ReadLine();
        if (line is null) return Fail("EOFError", "EOF when reading a line");
        return line;
    }
    public static object InputPrompt(object? prompt)
    {
        if (prompt is not null)
            StdIo.Write((string)Stringify(prompt));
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
        // Presize from the '\n' count (exact for \n and \r\n text): doubling a large list
        // leaves its outgrown arrays on the LOH, whose small initial budget then forces a gen2.
        var lines = new List<object?>(input.Length < 4096 ? 0 : MemoryExtensions.Count(input.AsSpan(), '\n') + 1);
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

/// Process stdin/stdout as raw UTF-8 on fds 0/1 with libc read/write. System.Console's startup
/// (terminal setup, LANG charset lookup, SyncTextReader/Writer) costs milliseconds per process,
/// and so do the generic/vectorized span helpers whose type instantiations load on first use;
/// the loops here touch only byte[]/char[]/string. Output is line-flushed on a terminal and
/// block-buffered otherwise, as CPython does; Console's replacement of invalid UTF-8/UTF-16 is kept.
/// Platforms without a libc read/write export fall back to System.Console streams.
internal static unsafe class StdIo
{
    // No static initializers: a class constructor would run (and cost a class-init check and
    // ~0.2 ms) at first use. The replacing UTF-8 encoder is only needed for non-ASCII text.
    private static class Utf8Holder
    {
        internal static readonly UTF8Encoding Value = new(false, false);
    }
    private static UTF8Encoding Utf8 => Utf8Holder.Value;
    private static Stream? fallbackIn, fallbackOut;

    // libSystem.Native ships with every Unix .NET runtime and is already loaded by CoreLib; its
    // shims retry EINTR. Blittable signatures with runtime marshalling disabled let crossgen2
    // precompile these calls (no IL stubs, no symbol-name marshalling).
    [System.Runtime.InteropServices.DllImport("libSystem.Native", EntryPoint = "SystemNative_Read")]
    private static extern int SysRead(nint fd, byte* buffer, int count);
    [System.Runtime.InteropServices.DllImport("libSystem.Native", EntryPoint = "SystemNative_Write")]
    private static extern int SysWrite(nint fd, byte* buffer, int count);
    // _exit, not exit: atexit handlers re-enter runtime shutdown work. dlsym on libSystem.Native's
    // handle also searches its libc dependency, which avoids probing paths for a "libc" library.
    // Tested on Linux (glibc); relies on dlsym of the libSystem.Native handle finding libc's _exit
    // among its dependencies, which glibc, musl and macOS two-level lookups all do.
    [System.Runtime.InteropServices.DllImport("libSystem.Native", EntryPoint = "_exit")]
    private static extern void SysExit(int status);

    public static void Exit(int status) => SysExit(status);

    private const int EPIPE = 32;

    private static void WriteFd(byte[] data, int len)
    {
        if (OperatingSystem.IsWindows())
        {
            WriteFallback(data, len);
            return;
        }
        int off = 0;
        fixed (byte* p = data)
        {
            while (off < len)
            {
                int n = SysWrite(1, p + off, len - off);
                if (n >= 0) { off += n; continue; }
                int errno = LastErrno();
                // Like System.Console on Unix, a closed reader silently drops output.
                if (errno == EPIPE) return;
                throw new IOException("write failed", errno);
            }
        }
    }

    private static int ReadFd(byte[] data, int off, int count)
    {
        if (OperatingSystem.IsWindows())
            return ReadFallback(data, off, count);
        fixed (byte* p = data)
        {
            int n = SysRead(0, p + off, count);
            if (n >= 0) return n;
            throw new IOException("read failed", LastErrno());
        }
    }

    // Cold paths kept out of the hot methods' bodies (see Runtime.ReportFailure): referencing
    // Console or Marshal would load System.Console.dll / System.Runtime.InteropServices.dll when
    // WriteFd and ReadFd are JIT-compiled, though Unix never runs these branches.
    [System.Runtime.CompilerServices.MethodImpl(System.Runtime.CompilerServices.MethodImplOptions.NoInlining)]
    private static void WriteFallback(byte[] data, int len)
    {
        (fallbackOut ??= Console.OpenStandardOutput()).Write(data, 0, len);
        fallbackOut.Flush();
    }

    [System.Runtime.CompilerServices.MethodImpl(System.Runtime.CompilerServices.MethodImplOptions.NoInlining)]
    private static int ReadFallback(byte[] data, int off, int count)
        => (fallbackIn ??= Console.OpenStandardInput()).Read(data, off, count);

    [System.Runtime.CompilerServices.MethodImpl(System.Runtime.CompilerServices.MethodImplOptions.NoInlining)]
    // Reads errno directly: SetLastError = true is rejected under DisableRuntimeMarshalling, and the
    // blittable call returns straight here, so errno is read before other native code can run in the
    // common case. A clobbered value only changes an error message or turns a silent EPIPE into an
    // IOException.
    private static int LastErrno() => System.Runtime.InteropServices.Marshal.GetLastSystemError();

    private static byte[]? outBuf;
    private static int outLen;
    private static bool lineFlush;

    // Line-flush on a terminal, as CPython decides with isatty; pipes, files and sockets are
    // block-buffered. (A /proc/self/fd link lookup costs ~2 ms of path-marshalling type loads.)
    [System.Runtime.InteropServices.DllImport("libSystem.Native", EntryPoint = "SystemNative_IsATty")]
    private static extern int SysIsATty(nint fd);

    private static bool IsTerminal(int fd) => OperatingSystem.IsWindows() || SysIsATty(fd) != 0;

    public static void WriteLine(string text)
    {
        Write(text);
        byte[] buf = outBuf!;
        if (outLen == buf.Length) FlushOut();
        buf[outLen++] = (byte)'\n';
        if (lineFlush) FlushOut();
    }

    public static void Write(string text)
    {
        if (outBuf is null)
        {
            outBuf = new byte[8192];
            lineFlush = IsTerminal(1);
        }
        int len = text.Length;
        if (outLen + len > outBuf.Length)
        {
            FlushOut();
            if (len > outBuf.Length)
            {
                byte[] big = Utf8.GetBytes(text);
                WriteFd(big, big.Length);
                return;
            }
        }
        // ASCII fast path; anything else goes through the encoder.
        byte[] buf = outBuf;
        int o = outLen;
        for (int i = 0; i < len; i++)
        {
            char c = text[i];
            if (c >= 0x80)
            {
                if (outLen + Utf8.GetMaxByteCount(len) > buf.Length)
                {
                    FlushOut();
                    if (Utf8.GetMaxByteCount(len) > buf.Length)
                    {
                        byte[] big = Utf8.GetBytes(text);
                        WriteFd(big, big.Length);
                        return;
                    }
                }
                outLen += Utf8.GetBytes(text, 0, len, buf, outLen);
                return;
            }
            buf[o + i] = (byte)c;
        }
        outLen = o + len;
    }

    public static void Reset()
    {
        outBuf = null;
        outLen = 0;
#if IMRE_HAS_INPUT
        inBuf = null;
        inPos = inEnd = 0;
        inEof = false;
#endif
    }

    public static void FlushOut()
    {
        if (outLen == 0) return;
        int len = outLen;
        outLen = 0;
        WriteFd(outBuf!, len);
    }

#if IMRE_HAS_INPUT
    private static byte[]? inBuf;
    private static char[]? lineChars;
    private static int inPos, inEnd;
    private static bool inEof;

    private static bool Fill()
    {
        if (inEof) return false;
        inBuf ??= new byte[8192];
        if (inPos > 0)
        {
            Buffer.BlockCopy(inBuf, inPos, inBuf, 0, inEnd - inPos);
            inEnd -= inPos;
            inPos = 0;
        }
        if (inEnd == inBuf.Length)
        {
            byte[] grown = new byte[inBuf.Length * 2];
            Buffer.BlockCopy(inBuf, 0, grown, 0, inEnd);
            inBuf = grown;
        }
        int n = ReadFd(inBuf, inEnd, inBuf.Length - inEnd);
        if (n <= 0) { inEof = true; return false; }
        inEnd += n;
        return true;
    }

    private static string Decode(int start, int count)
    {
        byte[] buf = inBuf!;
        if (lineChars is null || lineChars.Length < count) lineChars = new char[Math.Max(count, 256)];
        char[] chars = lineChars;
        for (int i = 0; i < count; i++)
        {
            byte b = buf[start + i];
            if (b >= 0x80) return Utf8.GetString(buf, start, count);
            chars[i] = (char)b;
        }
        return new string(chars, 0, count);
    }

    /// TextReader.ReadLine semantics: \n, \r and \r\n end a line; null at end of input.
    public static string? ReadLine()
    {
        int scan = inPos;
        inBuf ??= new byte[8192];
        while (true)
        {
            byte[] buf = inBuf;
            int end = scan;
            while (end < inEnd && buf[end] != (byte)'\n' && buf[end] != (byte)'\r') end++;
            if (end < inEnd)
            {
                if (buf[end] == (byte)'\r' && end + 1 == inEnd)
                {
                    int rel = end - inPos;
                    Fill();
                    end = inPos + rel;
                    buf = inBuf;
                }
                string line = Decode(inPos, end - inPos);
                int next = end + 1;
                if (buf[end] == (byte)'\r' && next < inEnd && buf[next] == (byte)'\n') next++;
                inPos = next;
                return line;
            }
            int consumed = inEnd - inPos;
            if (!Fill())
            {
                if (inEnd == inPos) return null;
                string rest = Decode(inPos, inEnd - inPos);
                inPos = inEnd;
                return rest;
            }
            scan = inPos + consumed;
        }
    }
#endif
}
