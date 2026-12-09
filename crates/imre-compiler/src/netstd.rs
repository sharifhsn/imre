//! Standard-library functions and objects lowered as direct calls into the native runtime.
//!
//! Each entry binds scalar operands (numbers, strings, bytes) in Python call order and
//! calls one `imre_net_*` runtime function. The runtime reports failure through the
//! pending error, which the emitter checks after every such call.

use crate::ir::Type;

/// Runtime objects with a fixed set of methods, represented as one opaque handle.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum NativeClass {
    /// The buffered binary reader returned by socket.makefile("rb").
    SocketFile,
    /// The object zlib.decompressobj() returns.
    Decompress,
    /// ssl.SSLContext: the TLS configuration that wraps client sockets.
    SslContext,
    /// importlib.resources.as_file(path) for a file already on disk.
    ResourceContext,
    /// array.array with an integer typecode.
    IntArray,
    /// array.array with the f or d typecode.
    FloatArray,
}

impl NativeClass {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::SocketFile => "socket.SocketIO",
            Self::Decompress => "zlib.Decompress",
            Self::SslContext => "ssl.SSLContext",
            Self::ResourceContext => "importlib.resources.as_file context",
            Self::IntArray | Self::FloatArray => "array.array",
        }
    }

    /// The runtime call that leaves a `with` block over an object of this class.
    pub(crate) fn close(self) -> Option<&'static str> {
        match self {
            Self::SocketFile => Some("imre_net_file_close"),
            Self::Decompress
            | Self::SslContext
            | Self::ResourceContext
            | Self::IntArray
            | Self::FloatArray => None,
        }
    }
}

/// How one supplied argument is converted before the runtime call.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Operand {
    Int,
    /// Accepts an int or a float, as a C double conversion does.
    Float,
    Str,
    Bytes,
    /// A filesystem path spelled as str or pathlib.Path.
    Path,
    ByteArray,
    /// An exact list[str]; the frontend supplies the interned list type.
    StrList,
    /// An exact list[bytes], supplied like StrList.
    BytesList,
}

impl Operand {
    pub(crate) fn ty(self) -> Type {
        match self {
            Self::Int => Type::Int,
            Self::Float => Type::Float,
            Self::Str | Self::Path => Type::Str,
            Self::Bytes => Type::Bytes,
            Self::ByteArray => Type::ByteArray,
            Self::StrList | Self::BytesList => Type::PythonObject,
        }
    }
}

/// The value of an omitted argument.
#[derive(Clone, Copy)]
pub(crate) enum Preset {
    Int(i64),
}

pub(crate) struct Param {
    pub name: &'static str,
    pub operand: Operand,
    pub preset: Option<Preset>,
}

const fn req(name: &'static str, operand: Operand) -> Param {
    Param {
        name,
        operand,
        preset: None,
    }
}

const fn opt(name: &'static str, operand: Operand, preset: Preset) -> Param {
    Param {
        name,
        operand,
        preset: Some(preset),
    }
}

pub(crate) struct NativeFn {
    /// The public name, used in diagnostics and by the module tables.
    pub key: &'static str,
    pub symbol: &'static str,
    pub params: &'static [Param],
    /// Leading parameters that cannot be passed by keyword.
    pub positional_only: usize,
    pub returns: Type,
}

pub(crate) static NATIVE_FNS: &[NativeFn] = &[
    NativeFn {
        key: "time.monotonic",
        symbol: "imre_net_monotonic",
        params: &[],
        positional_only: 0,
        returns: Type::Float,
    },
    NativeFn {
        key: "os.path.isfile",
        symbol: "imre_net_isfile",
        params: &[req("path", Operand::Path)],
        positional_only: 0,
        returns: Type::Bool,
    },
    NativeFn {
        key: "os.path.isdir",
        symbol: "imre_net_isdir",
        params: &[req("s", Operand::Path)],
        positional_only: 0,
        returns: Type::Bool,
    },
    NativeFn {
        key: "os.path.expanduser",
        symbol: "imre_net_expanduser",
        params: &[req("path", Operand::Path)],
        positional_only: 0,
        returns: Type::Str,
    },
    NativeFn {
        key: "os.path.expandvars",
        symbol: "imre_net_expandvars",
        params: &[req("path", Operand::Path)],
        positional_only: 0,
        returns: Type::Str,
    },
    NativeFn {
        key: "os.urandom",
        symbol: "imre_net_urandom",
        params: &[req("size", Operand::Int)],
        positional_only: 1,
        returns: Type::Bytes,
    },
    NativeFn {
        key: "random.uniform",
        symbol: "imre_net_uniform",
        params: &[req("a", Operand::Float), req("b", Operand::Float)],
        positional_only: 0,
        returns: Type::Float,
    },
    NativeFn {
        key: "binascii.hexlify",
        symbol: "imre_net_hexlify",
        params: &[req("data", Operand::Bytes)],
        positional_only: 0,
        returns: Type::Bytes,
    },
    NativeFn {
        key: "urllib.parse.unquote_plus",
        symbol: "imre_net_unquote_plus",
        params: &[req("string", Operand::Str)],
        positional_only: 0,
        returns: Type::Str,
    },
    NativeFn {
        key: "re.escape",
        symbol: "imre_net_re_escape",
        params: &[req("pattern", Operand::Str)],
        positional_only: 0,
        returns: Type::Str,
    },
    NativeFn {
        key: "socket.gethostbyname",
        symbol: "imre_net_gethostbyname",
        params: &[req("hostname", Operand::Str)],
        positional_only: 1,
        returns: Type::Str,
    },
    NativeFn {
        key: "socket.inet_aton",
        symbol: "imre_net_inet_aton",
        params: &[req("ip_string", Operand::Str)],
        positional_only: 1,
        returns: Type::Bytes,
    },
    NativeFn {
        key: "threading.get_ident",
        symbol: "imre_net_get_ident",
        params: &[],
        positional_only: 0,
        returns: Type::Int,
    },
    NativeFn {
        key: "zlib.decompress",
        symbol: "imre_net_zlib_decompress",
        params: &[
            req("data", Operand::Bytes),
            opt("wbits", Operand::Int, Preset::Int(15)),
            opt("bufsize", Operand::Int, Preset::Int(16384)),
        ],
        positional_only: 1,
        returns: Type::Bytes,
    },
    NativeFn {
        key: "zlib.compress",
        symbol: "imre_net_zlib_compress",
        params: &[
            req("data", Operand::Bytes),
            opt("level", Operand::Int, Preset::Int(-1)),
            opt("wbits", Operand::Int, Preset::Int(15)),
        ],
        positional_only: 1,
        returns: Type::Bytes,
    },
    NativeFn {
        key: "zlib.decompressobj",
        symbol: "imre_net_zlib_decompressobj",
        params: &[opt("wbits", Operand::Int, Preset::Int(15))],
        positional_only: 0,
        returns: Type::Native(NativeClass::Decompress),
    },
    NativeFn {
        key: "ssl.SSLContext",
        symbol: "imre_net_tls_context",
        params: &[opt("protocol", Operand::Int, Preset::Int(2))],
        positional_only: 0,
        returns: Type::Native(NativeClass::SslContext),
    },
    NativeFn {
        key: "ssl.create_default_context",
        symbol: "imre_net_tls_default_context",
        params: &[],
        positional_only: 0,
        returns: Type::Native(NativeClass::SslContext),
    },
    NativeFn {
        key: "socket.inet_ntoa",
        symbol: "imre_net_inet_ntoa",
        params: &[req("packed_ip", Operand::Bytes)],
        positional_only: 1,
        returns: Type::Str,
    },
];

pub(crate) fn native_fn(key: &str) -> Option<&'static NativeFn> {
    NATIVE_FNS.iter().find(|function| function.key == key)
}

/// The exception class a module table names with a native key.
pub(crate) fn exception_kind(key: &str) -> Option<u32> {
    use imre_ast::exceptions::Kind;
    let kind = match key {
        "ssl.SSLError" => Kind::SslError,
        "ssl.SSLCertVerificationError" => Kind::SslCertVerificationError,
        "ssl.SSLZeroReturnError" => Kind::SslZeroReturnError,
        "ssl.SSLWantReadError" => Kind::SslWantReadError,
        "ssl.SSLWantWriteError" => Kind::SslWantWriteError,
        "ssl.SSLSyscallError" => Kind::SslSyscallError,
        "ssl.SSLEOFError" => Kind::SslEofError,
        _ => return None,
    };
    Some(kind as u32)
}

/// The static type of a method receiver.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Receiver {
    Socket,
    Bytes,
    Class(NativeClass),
}

pub(crate) struct NativeMethod {
    pub receiver: Receiver,
    pub name: &'static str,
    pub symbol: &'static str,
    pub params: &'static [Param],
    pub returns: Type,
}

const fn file_method(
    name: &'static str,
    symbol: &'static str,
    params: &'static [Param],
    returns: Type,
) -> NativeMethod {
    NativeMethod {
        receiver: Receiver::Class(NativeClass::SocketFile),
        name,
        symbol,
        params,
        returns,
    }
}

const fn context_method(
    name: &'static str,
    symbol: &'static str,
    params: &'static [Param],
) -> NativeMethod {
    NativeMethod {
        receiver: Receiver::Class(NativeClass::SslContext),
        name,
        symbol,
        params,
        returns: Type::None,
    }
}

const SIZE: &[Param] = &[opt("size", Operand::Int, Preset::Int(-1))];

const fn array_method(
    class: NativeClass,
    name: &'static str,
    symbol: &'static str,
    params: &'static [Param],
    returns: Type,
) -> NativeMethod {
    NativeMethod {
        receiver: Receiver::Class(class),
        name,
        symbol,
        params,
        returns,
    }
}

const INDEX: Param = req("index", Operand::Int);
const ARRAY_INT_SET: &[Param] = &[req("index", Operand::Int), req("value", Operand::Int)];
const ARRAY_FLOAT_SET: &[Param] = &[req("index", Operand::Int), req("value", Operand::Float)];

pub(crate) static NATIVE_METHODS: &[NativeMethod] = &[
    array_method(NativeClass::IntArray, "__len__", "imre_net_array_len", &[], Type::Int),
    array_method(NativeClass::FloatArray, "__len__", "imre_net_array_len", &[], Type::Int),
    array_method(
        NativeClass::IntArray,
        "__getitem__",
        "imre_net_array_getitem",
        &[INDEX],
        Type::Int,
    ),
    array_method(
        NativeClass::FloatArray,
        "__getitem__",
        "imre_net_array_getitem_float",
        &[INDEX],
        Type::Float,
    ),
    array_method(
        NativeClass::IntArray,
        "__setitem__",
        "imre_net_array_setitem",
        ARRAY_INT_SET,
        Type::None,
    ),
    array_method(
        NativeClass::FloatArray,
        "__setitem__",
        "imre_net_array_setitem_float",
        ARRAY_FLOAT_SET,
        Type::None,
    ),
    array_method(
        NativeClass::IntArray,
        "append",
        "imre_net_array_append",
        &[req("value", Operand::Int)],
        Type::None,
    ),
    array_method(
        NativeClass::FloatArray,
        "append",
        "imre_net_array_append_float",
        &[req("value", Operand::Float)],
        Type::None,
    ),
    NativeMethod {
        receiver: Receiver::Socket,
        name: "recv_into",
        symbol: "imre_net_sock_recv_into",
        params: &[
            req("buffer", Operand::ByteArray),
            opt("nbytes", Operand::Int, Preset::Int(0)),
            opt("flags", Operand::Int, Preset::Int(0)),
        ],
        returns: Type::Int,
    },
    NativeMethod {
        receiver: Receiver::Socket,
        name: "do_handshake",
        symbol: "imre_net_tls_do_handshake",
        params: &[],
        returns: Type::None,
    },
    NativeMethod {
        receiver: Receiver::Socket,
        name: "unwrap",
        symbol: "imre_net_tls_unwrap",
        params: &[],
        returns: Type::Socket,
    },
    context_method("load_default_certs", "imre_net_tls_load_default_certs", &[]),
    context_method(
        "set_default_verify_paths",
        "imre_net_tls_load_default_certs",
        &[],
    ),
    context_method(
        "load_verify_locations",
        "imre_net_tls_load_verify_locations",
        &[req("cafile", Operand::Path)],
    ),
    context_method(
        "set_ciphers",
        "imre_net_tls_set_ciphers",
        &[req("ciphers", Operand::Str)],
    ),
    context_method(
        "set_alpn_protocols",
        "imre_net_tls_set_alpn",
        &[req("alpn_protocols", Operand::StrList)],
    ),
    file_method("read", "imre_net_file_read", SIZE, Type::Bytes),
    file_method("readline", "imre_net_file_readline", SIZE, Type::Bytes),
    file_method("read1", "imre_net_file_read1", SIZE, Type::Bytes),
    file_method(
        "readinto",
        "imre_net_file_readinto",
        &[req("buffer", Operand::ByteArray)],
        Type::Int,
    ),
    file_method(
        "peek",
        "imre_net_file_peek",
        &[opt("size", Operand::Int, Preset::Int(0))],
        Type::Bytes,
    ),
    file_method("fileno", "imre_net_file_fileno", &[], Type::Int),
    file_method("close", "imre_net_file_close", &[], Type::None),
    file_method("flush", "imre_net_file_flush", &[], Type::None),
    NativeMethod {
        receiver: Receiver::Class(NativeClass::Decompress),
        name: "decompress",
        symbol: "imre_net_zlib_obj_decompress",
        params: &[
            req("data", Operand::Bytes),
            opt("max_length", Operand::Int, Preset::Int(0)),
        ],
        returns: Type::Bytes,
    },
    NativeMethod {
        receiver: Receiver::Class(NativeClass::Decompress),
        name: "flush",
        symbol: "imre_net_zlib_obj_flush",
        params: &[opt("length", Operand::Int, Preset::Int(16384))],
        returns: Type::Bytes,
    },
    NativeMethod {
        receiver: Receiver::Bytes,
        name: "isascii",
        symbol: "imre_net_bytes_isascii",
        params: &[],
        returns: Type::Bool,
    },
    NativeMethod {
        receiver: Receiver::Bytes,
        name: "lower",
        symbol: "imre_net_bytes_lower",
        params: &[],
        returns: Type::Bytes,
    },
    NativeMethod {
        receiver: Receiver::Bytes,
        name: "upper",
        symbol: "imre_net_bytes_upper",
        params: &[],
        returns: Type::Bytes,
    },
    NativeMethod {
        receiver: Receiver::Bytes,
        name: "startswith",
        symbol: "imre_net_bytes_startswith",
        params: &[req("prefix", Operand::Bytes)],
        returns: Type::Bool,
    },
    NativeMethod {
        receiver: Receiver::Bytes,
        name: "endswith",
        symbol: "imre_net_bytes_endswith",
        params: &[req("suffix", Operand::Bytes)],
        returns: Type::Bool,
    },
    NativeMethod {
        receiver: Receiver::Bytes,
        name: "join",
        symbol: "imre_net_bytes_join",
        params: &[req("iterable_of_bytes", Operand::BytesList)],
        returns: Type::Bytes,
    },
];

pub(crate) fn native_method(receiver: Receiver, name: &str) -> Option<&'static NativeMethod> {
    NATIVE_METHODS
        .iter()
        .find(|method| method.receiver == receiver && method.name == name)
}

/// A data attribute read through a runtime getter.
pub(crate) struct NativeProperty {
    pub class: NativeClass,
    pub name: &'static str,
    pub getter: &'static str,
    /// The runtime call for an assignment, taking the value and then the object.
    pub setter: Option<&'static str>,
    pub ty: Type,
}

const fn property(
    class: NativeClass,
    name: &'static str,
    getter: &'static str,
    ty: Type,
) -> NativeProperty {
    NativeProperty {
        class,
        name,
        getter,
        setter: None,
        ty,
    }
}

const fn context_property(
    name: &'static str,
    getter: &'static str,
    setter: &'static str,
    ty: Type,
) -> NativeProperty {
    NativeProperty {
        class: NativeClass::SslContext,
        name,
        getter,
        setter: Some(setter),
        ty,
    }
}

pub(crate) static NATIVE_PROPERTIES: &[NativeProperty] = &[
    property(NativeClass::IntArray, "typecode", "imre_net_array_typecode", Type::Str),
    property(NativeClass::FloatArray, "typecode", "imre_net_array_typecode", Type::Str),
    property(NativeClass::IntArray, "itemsize", "imre_net_array_itemsize", Type::Int),
    property(NativeClass::FloatArray, "itemsize", "imre_net_array_itemsize", Type::Int),
    context_property(
        "verify_mode",
        "imre_net_tls_get_verify_mode",
        "imre_net_tls_set_verify_mode",
        Type::Int,
    ),
    context_property(
        "check_hostname",
        "imre_net_tls_get_check_hostname",
        "imre_net_tls_set_check_hostname",
        Type::Bool,
    ),
    context_property(
        "options",
        "imre_net_tls_get_options",
        "imre_net_tls_set_options",
        Type::Int,
    ),
    context_property(
        "verify_flags",
        "imre_net_tls_get_verify_flags",
        "imre_net_tls_set_verify_flags",
        Type::Int,
    ),
    property(
        NativeClass::SocketFile,
        "closed",
        "imre_net_file_closed",
        Type::Bool,
    ),
    property(
        NativeClass::Decompress,
        "unconsumed_tail",
        "imre_net_zlib_obj_unconsumed_tail",
        Type::Bytes,
    ),
    property(
        NativeClass::Decompress,
        "unused_data",
        "imre_net_zlib_obj_unused_data",
        Type::Bytes,
    ),
    property(
        NativeClass::Decompress,
        "eof",
        "imre_net_zlib_obj_eof",
        Type::Bool,
    ),
];

pub(crate) fn native_property(class: NativeClass, name: &str) -> Option<&'static NativeProperty> {
    NATIVE_PROPERTIES
        .iter()
        .find(|property| property.class == class && property.name == name)
}

fn parameter_type(ty: Type) -> &'static str {
    match ty {
        Type::Int => "i64",
        Type::Float => "double",
        Type::Bool => "i1 zeroext",
        _ => "ptr",
    }
}

fn return_type(ty: Type) -> &'static str {
    match ty {
        Type::None => "void",
        Type::Int => "i64",
        Type::Float => "double",
        Type::Bool => "zeroext i1",
        _ => "ptr",
    }
}

/// Runtime entry points with operand layouts the tables cannot describe.
const EXTRA_DECLARATIONS: &str = "\
declare i64 @imre_net_timegm(i64, i64, i64, i64, i64, i64)
declare void @imre_net_warn(ptr, i64, i64, i64, ptr, ptr, ptr, i64, ptr)
declare void @imre_net_url_parse(ptr, i32, ptr, i32, i32, ptr)
declare ptr @imre_net_url_unparse(ptr, i32)
declare void @imre_net_url_defrag(ptr, i32, ptr)
declare void @imre_net_sock_settimeout(ptr, double, i1 zeroext)
declare zeroext i1 @imre_net_sock_blocking(ptr)
declare double @imre_net_sock_timeout(ptr)
declare void @imre_net_setdefaulttimeout(double, i1 zeroext)
declare zeroext i1 @imre_net_defaulttimeout_none()
declare double @imre_net_defaulttimeout()
declare ptr @imre_net_sock_makefile(ptr)
declare ptr @imre_net_resource_context(ptr)
declare ptr @imre_net_punycode_encode(ptr)
declare ptr @imre_net_punycode_decode(ptr)
declare ptr @imre_net_resource_enter(ptr)
declare void @imre_net_resource_exit(ptr)
declare void @imre_net_atexit_register(i64)
declare zeroext i1 @imre_net_atexit_pending()
declare i64 @imre_net_atexit_pop()
declare ptr @imre_net_create_connection(ptr, double, i1 zeroext, i1 zeroext, ptr)
declare ptr @imre_net_getaddrinfo(ptr, i64, i64, i64, i64, i64, ptr, ptr)
declare ptr @imre_net_tls_wrap(ptr, ptr, ptr, i1 zeroext, i1 zeroext)
declare zeroext i1 @imre_net_tls_has_alpn(ptr)
declare ptr @imre_net_tls_alpn(ptr)
declare zeroext i1 @imre_net_tls_has_version(ptr)
declare ptr @imre_net_tls_version(ptr)
declare ptr @imre_net_array_new(i64)
declare void @imre_net_array_extend_constants(ptr, ptr)
declare i64 @imre_net_array_bisect(ptr, i64, i64)
declare i64 @imre_net_array_bisect_float(ptr, double, i64)
";

fn declare(output: &mut String, returns: Type, symbol: &str, receiver: bool, params: &[Param]) {
    let params = receiver
        .then_some("ptr")
        .into_iter()
        .chain(params.iter().map(|param| parameter_type(param.operand.ty())))
        .collect::<Vec<_>>()
        .join(", ");
    output.push_str(&format!(
        "declare {} @{symbol}({params})\n",
        return_type(returns)
    ));
}

/// LLVM declarations for every runtime function this module can call.
pub(crate) fn write_declarations(output: &mut String) {
    for function in NATIVE_FNS {
        declare(output, function.returns, function.symbol, false, function.params);
    }
    for (index, method) in NATIVE_METHODS.iter().enumerate() {
        // Two Python names can share one runtime entry point.
        if NATIVE_METHODS[..index]
            .iter()
            .any(|earlier| earlier.symbol == method.symbol)
        {
            continue;
        }
        declare(output, method.returns, method.symbol, true, method.params);
    }
    for (index, property) in NATIVE_PROPERTIES.iter().enumerate() {
        if NATIVE_PROPERTIES[..index]
            .iter()
            .any(|earlier| earlier.getter == property.getter)
        {
            continue;
        }
        declare(output, property.ty, property.getter, true, &[]);
        if let Some(setter) = property.setter {
            output.push_str(&format!(
                "declare void @{setter}({}, ptr)\n",
                parameter_type(property.ty)
            ));
        }
    }
    output.push_str(EXTRA_DECLARATIONS);
}
