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
    /// CPython 3.14 exception types which contribute storage beyond
    /// their parent. Unrelated contributions cannot share one instance.
    pub fn solid_base(mut self) -> Self {
        use ErrorClass::*;
        loop {
            match self {
                BaseException
                | SystemExit
                | AttributeError
                | ImportError
                | NameError
                | OSError
                | StopIteration
                | SyntaxError
                | UnicodeDecodeError
                | UnicodeEncodeError
                | UnicodeTranslateError => return self,
                _ => self = self.parent().expect("only BaseException has no parent"),
            }
        }
    }
    pub fn lineage(self) -> Vec<Self> {
        let mut order = Vec::new();
        let mut next = Some(self);
        while let Some(item) = next {
            order.push(item);
            if self == Self::UnsupportedOperation && item == Self::OSError {
                order.push(Self::ValueError);
            }
            next = item.parent();
        }
        order
    }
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
        for &base in ErrorClass::ALL {
            assert_eq!(e.is_a(base), e.lineage().contains(&base));
        }
    }
    assert!(IndexError.is_a(LookupError));
    assert!(UnsupportedOperation.is_a(OSError) && UnsupportedOperation.is_a(ValueError));
    assert_eq!(crate::Builtin::named("UnsupportedOperation"), None);
    assert!(!KeyError.is_a(IndexError));
    assert!(!KeyboardInterrupt.is_a(Exception));
}
