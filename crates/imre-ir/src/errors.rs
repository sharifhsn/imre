//! Closed hierarchy shared by builtin resolution and exception matching.
//! Exception groups require separate matching semantics.
macro_rules! errors {
    ($root:ident, $($name:ident : $parent:ident),+ $(,)?)=>{
        #[derive(Clone,Copy,Debug,PartialEq,Eq,Hash,PartialOrd,Ord)]
        #[repr(u8)]
        pub enum ErrorClass { $root,$($name),+ }

        impl ErrorClass {
            pub const ALL: &'static [Self]=&[Self::$root,$(Self::$name),+];
            pub const fn name(self)->&'static str {
                match self { Self::$root=>stringify!($root),$(Self::$name=>stringify!($name)),+ }
            }
            pub fn named(name:&str)->Option<Self>{
                match name{
                    stringify!($root)=>Some(Self::$root),
                    $(stringify!($name)=>Some(Self::$name),)+
                    "EnvironmentError"|"IOError"=>Some(Self::OSError),
                    _=>None
                }
            }
            pub const fn parent(self)->Option<Self>{
                match self{Self::$root=>None,$(Self::$name=>Some(Self::$parent)),+}
            }
            pub fn is_a(mut self,base:Self)->bool{
                // io.UnsupportedOperation has the two builtin bases
                // OSError and ValueError. Both participate in catching.
                if self==Self::UnsupportedOperation && base==Self::ValueError {return true;}
                while self!=base{
                    let Some(parent)=self.parent()else{return false;};
                    self=parent;
                }
                true
            }
        }
    }
}

errors! {
    BaseException,
    SystemExit:BaseException, KeyboardInterrupt:BaseException, GeneratorExit:BaseException,
    Exception:BaseException, StopIteration:Exception, StopAsyncIteration:Exception,
    ArithmeticError:Exception, FloatingPointError:ArithmeticError,
    OverflowError:ArithmeticError, ZeroDivisionError:ArithmeticError,
    AssertionError:Exception, AttributeError:Exception, BufferError:Exception,
    EOFError:Exception, ImportError:Exception, ModuleNotFoundError:ImportError,
    LookupError:Exception, IndexError:LookupError, KeyError:LookupError,
    MemoryError:Exception, NameError:Exception, UnboundLocalError:NameError,
    OSError:Exception, UnsupportedOperation:OSError, BlockingIOError:OSError,ChildProcessError:OSError,
    ConnectionError:OSError,BrokenPipeError:ConnectionError,
    ConnectionAbortedError:ConnectionError, ConnectionRefusedError:ConnectionError,
    ConnectionResetError:ConnectionError,FileExistsError:OSError,FileNotFoundError:OSError,
    InterruptedError:OSError,IsADirectoryError:OSError,NotADirectoryError:OSError,
    PermissionError:OSError,ProcessLookupError:OSError,TimeoutError:OSError,
    ReferenceError:Exception, RuntimeError:Exception, NotImplementedError:RuntimeError,
    RecursionError:RuntimeError,SyntaxError:Exception,IndentationError:SyntaxError,
    TabError:IndentationError,SystemError:Exception,TypeError:Exception,ValueError:Exception,
    UnicodeError:ValueError, UnicodeDecodeError:UnicodeError,UnicodeEncodeError:UnicodeError,
    UnicodeTranslateError:UnicodeError,Warning:Exception,BytesWarning:Warning,
    DeprecationWarning:Warning, EncodingWarning:Warning,FutureWarning:Warning,
    ImportWarning:Warning,PendingDeprecationWarning:Warning,ResourceWarning:Warning,
    RuntimeWarning:Warning, SyntaxWarning:Warning, UnicodeWarning:Warning,UserWarning:Warning,
}

impl ErrorClass {
    pub const fn module(self) -> &'static str {
        match self {
            Self::UnsupportedOperation => "io",
            _ => "builtins",
        }
    }
}

#[test]
fn exception_tags_are_distinct_and_rooted() {
    use ErrorClass::*;
    for (i, &e) in ErrorClass::ALL.iter().enumerate() {
        assert_eq!(i, e as usize);
        assert_eq!(ErrorClass::named(e.name()), Some(e));
        assert!(e.is_a(BaseException));
    }
    assert!(IndexError.is_a(LookupError));
    assert!(UnsupportedOperation.is_a(OSError) && UnsupportedOperation.is_a(ValueError));
    assert_eq!(crate::Builtin::named("UnsupportedOperation"), None);
    assert!(!KeyError.is_a(IndexError));
    assert!(!KeyboardInterrupt.is_a(Exception));
}
