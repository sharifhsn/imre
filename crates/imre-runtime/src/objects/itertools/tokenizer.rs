//! Read exactly one physical line when the tokenizer needs more input.
//! The scanner owns token text. The callback keeps its original stream alive.
use super::*;
use imre_ast::tokenizer::{Issue, Position, Token, Tokenizer};

pub(in crate::objects) struct Cursor {
    reader: OwnedWord,
    binary: bool,
    encoding: Option<Str>,
    scanner: Tokenizer,
    failed: bool,
}

/// # Safety
/// The rooted nullary callback returns bytes when binary is set, otherwise
/// a string. A non-null encoding is a rooted str independent of that ABI.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_tokenizer(
    reader: *const (),
    encoding: *const Str,
    extra: i32,
    binary: i32,
) -> *const Object {
    // SAFETY: acquire the callable record while the compiler roots all inputs.
    let reader = unsafe { WordKind::new(6).acquire(reader as usize) };
    // SAFETY: a present encoding is a live immutable string.
    let encoding = unsafe { encoding.as_ref() }.cloned();
    let cursor = Cursor {
        reader,
        binary: binary != 0,
        encoding,
        scanner: Tokenizer::new(extra != 0),
        failed: false,
    };
    crate::ObjectOwner::into_raw(adapter(Adapter::Tokenizer(RefCell::new(Some(Box::new(
        cursor,
    ))))))
}

pub(super) fn pull(slot: &RefCell<Option<Box<Cursor>>>) -> ItemResult {
    // No borrow may cross a call into application code. Reentry cannot take
    // a second mutable reference to the same in-flight scanner.
    let Some(mut cursor) = slot.take() else {
        return Err(Error::new(
            Kind::RuntimeError,
            "tokenizer is already executing",
        ));
    };
    let result = cursor.next();
    slot.replace(Some(cursor));
    result
}

#[repr(C)]
struct Reader<T> {
    call: unsafe extern "C" fn(*const ()) -> *const T,
    context: *const (),
}

impl Cursor {
    /// # Safety
    /// T must be the declared return ABI of the callable, paired with kind.
    unsafe fn read<T>(&self, kind: WordKind) -> Result<Option<OwnedWord>, Error> {
        // SAFETY: the guard owns the callable and its context for the call.
        let ptr = unsafe {
            let f = &*(self.reader.word as *const Reader<T>);
            (f.call)(f.context)
        };
        if !ptr.is_null() {
            // SAFETY: a successful call transfers a single owned result.
            return Ok(Some(unsafe { OwnedWord::from_owned(ptr as usize, kind) }));
        }
        let done = exceptions::imre_error_matches(Kind::StopIteration as u32) != 0;
        let error = exceptions::take_pending().expect("a failed line reader sets an exception");
        if done {
            Ok(None)
        } else {
            Err(Error::raised(error))
        }
    }

    fn read_line(&mut self) -> Result<(), Error> {
        if self.binary {
            // SAFETY: the compiler derives binary from the callback signature.
            let value = unsafe { self.read::<Bytes>(WordKind::new(8)) }?;
            let Some(encoding) = &self.encoding else {
                if value.is_none() {
                    self.scanner.feed("");
                    return Ok(());
                }
                return Err(Error::new(
                    Kind::TypeError,
                    "readline() returned a non-string object",
                ));
            };
            let bytes = value.as_ref().map_or(&[][..], |v| {
                // SAFETY: the result remains rooted until decoding completes.
                unsafe { (*(v.word as *const Bytes)).as_slice() }
            });
            if bytes.is_empty() {
                self.scanner.feed("");
            } else {
                let codec = codecs::Codec::lookup(encoding)?;
                let text = codec.decode(bytes, Some("replace"))?;
                self.scanner.feed(&text);
            }
        } else {
            // SAFETY: a non-binary entry has the nullary str ABI.
            let value = unsafe { self.read::<Str>(WordKind::STR) }?;
            if self.encoding.is_some() && value.is_some() {
                return Err(Error::new(
                    Kind::TypeError,
                    "readline() returned a non-bytes object",
                ));
            }
            let text = value.as_ref().map_or("", |v| {
                // SAFETY: feed consumes the borrowed text during this call.
                unsafe { (*(v.word as *const Str)).as_str() }
            });
            self.scanner.feed(text);
        }
        Ok(())
    }

    fn next(&mut self) -> ItemResult {
        if self.failed {
            return Err(Error::memory_error());
        }
        loop {
            if let Some(token) = self.scanner.pop() {
                return record(token.map_err(diagnostic)?).map(Some);
            }
            if self.scanner.finished() {
                return Ok(None);
            }
            self.failed = true;
            self.read_line()?;
            self.failed = false;
        }
    }
}

fn diagnostic(issue: Issue) -> Error {
    let kind = match issue.kind {
        "IndentationError" => Kind::IndentationError,
        "TabError" => Kind::TabError,
        "OverflowError" => Kind::OverflowError,
        _ => Kind::SyntaxError,
    };
    Error::tokenizer_issue(kind, issue)
}

fn integer(n: i64) -> OwnedWord {
    // SAFETY: kind 2 owns a canonical integer word.
    unsafe { OwnedWord::from_owned(Int::from(n).into_raw(), WordKind::new(2)) }
}

fn text(value: &str) -> OwnedWord {
    let raw = StrOwner::into_raw(literal_string(value));
    // SAFETY: transfer the fresh string owner to the matching word.
    unsafe { OwnedWord::from_owned(raw as usize, WordKind::STR) }
}

fn position((row, col): Position) -> Result<OwnedWord, Error> {
    records::tuples::tuple_from_words([integer(row), integer(col)].into_iter())
}

fn record(token: Token) -> Result<OwnedWord, Error> {
    records::tuples::tuple_from_words(
        [
            integer(token.code),
            text(&token.text),
            position(token.start)?,
            position(token.end)?,
            text(&token.line),
        ]
        .into_iter(),
    )
}
