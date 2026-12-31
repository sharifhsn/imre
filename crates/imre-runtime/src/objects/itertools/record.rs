//! An exact bound method crossing a Python Iterator[T] return boundary.
//! The adapter holds one callback owner and its concrete result descriptor.
//! Direct for-loops over records still call the method without a cursor.
use super::*;

pub(in crate::objects) struct RecordNext {
    callback: OwnedWord,
    result: WordKind,
}

#[repr(C)]
struct Bound<T> {
    call: unsafe extern "C" fn(*const ()) -> T,
    receiver: *const (),
}

impl RecordNext {
    fn receiver(&self) -> *const () {
        // SAFETY: every compiler-generated instance callback stores its
        // non-null receiver in the second slot, irrespective of result ABI.
        unsafe { *(self.callback.word as *const *const ()).add(1) }
    }

    /// # Safety
    /// T is exactly the C return ABI of the compiled bound method.
    unsafe fn invoke<T>(&self) -> T {
        // SAFETY: imre_record_cursor acquired the verified callback. Both
        // the context and entry stay rooted through recursive calls.
        unsafe {
            let entry = &*(self.callback.word as *const Bound<T>);
            (entry.call)(entry.receiver)
        }
    }

    pub(super) fn write_repr(&self, output: &mut values::ReprWriter<'_>) -> std::fmt::Result {
        // SAFETY: the bound method owns the source instance throughout.
        unsafe { values::try_write_repr(output, self.receiver() as Word, WordKind::new(6)) }
    }

    pub(in crate::objects) fn pull(&self, required: bool) -> ItemResult {
        // SAFETY: the compiler selects the result kind from the callback's
        // exact signature. Nullable fields, unions and enums use a full word.
        // A raised exception leaves no owned return value.
        let word = unsafe {
            match self.result.raw() {
                0 => self.invoke::<u8>() as Word,
                1 => self.invoke::<bool>() as Word,
                7 => self.invoke::<f64>().to_bits() as Word,
                2 | 9 | 10 | words::NULLABLE.. => self.invoke::<Word>(),
                _ => self.invoke::<*const ()>() as Word,
            }
        };
        if exceptions::imre_error_pending() != 0 {
            let done = !required && exceptions::imre_error_matches(Kind::StopIteration as u32) != 0;
            let raised = exceptions::take_pending().expect("pending iterator exception");
            if done {
                return Ok(None);
            }
            return Err(Error::raised(raised));
        }
        // SAFETY: success transfers exactly one owner. A zero optional
        // payload is an actual None item, distinct from exhaustion.
        Ok(Some(unsafe { OwnedWord::from_owned(word, self.result) }))
    }
}

/// # Safety
/// Root an instance-bound Callable[[], T] with an exact result descriptor.
/// Its context must be a live record with a side-effect-free self iterator.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_record_cursor(callback: *const (), result: u32) -> *const Object {
    // SAFETY: the caller keeps a native callable record live for acquisition.
    let callback = unsafe { WordKind::new(6).acquire(callback as Word) };
    crate::ObjectOwner::into_raw(adapter(Adapter::Record(RecordNext {
        callback,
        result: WordKind::new(result),
    })))
}

/// # Safety
/// The caller roots a native cursor. Use the result only for id() and is.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_cursor_identity_address(cursor: *const Object) -> *const () {
    // SAFETY: no callbacks run under the storage borrow. The rooted adapter
    // owns its instance and all other cursors have their own identity.
    unsafe {
        (*cursor).0.with(|storage| {
            if let Storage::IteratorAdapter(state) = storage
                && let Adapter::Record(bound) = state.as_ref()
            {
                return bound.receiver();
            }
            cursor.cast()
        })
    }
}
