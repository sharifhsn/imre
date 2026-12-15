//! A root used only for assignments and serialization can keep its parsed
//! representation until the first write. Its children remain views of their
//! original documents, including any values copied from a second document.
use super::{Node, View};
use crate::objects::mappings::{Mapping, TableOwner, dict_set};
use crate::objects::words::{OwnedWord, WordKind};
use crate::objects::{Object, Storage, object};
use crate::{Error, Kind, Str, StrOwner, Word, finish};

impl View {
    fn writable_fields(&self) -> Result<Storage, Error> {
        let node = &self.nodes[self.index];
        let Node::Object(fields) = node else {
            let message = match node {
                Node::Array(_) | Node::Deferred(_) => {
                    "list indices must be integers or slices, not str".to_owned()
                }
                value => format!("'{}' object does not support item assignment", value.kind()),
            };
            return Err(Error::new(Kind::TypeError, message));
        };
        let mut mapping = Mapping::new(3, 5);
        for (key, index) in fields.unique_entries()? {
            let key = fields.owner(key)?;
            let child = Self::try_handle(Storage::Json(View {
                nodes: self.nodes.child(),
                index,
            }))?;
            // SAFETY: these two new strong references match the mapping's
            // declared string and object kinds. Insertion consumes both.
            unsafe {
                mapping.insert_unique(
                    OwnedWord::from_owned(StrOwner::into_raw(key) as Word, WordKind::new(3)),
                    OwnedWord::from_owned(child as Word, WordKind::new(5)),
                )?;
            }
        }
        TableOwner::try_new(mapping).map(Storage::Dictionary)
    }
}

/// # Safety
/// All operands are rooted. The verifier proves that the destination was freshly
/// parsed and is observed only by this operation and the JSON encoder. The value
/// is a JSON view that cannot reference the destination.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_json_set_field(
    destination: *const Object,
    key: *const Str,
    value: *const Object,
) -> u32 {
    // SAFETY: the destination is private throughout the representation change.
    // Installing shallow child views does not call user code. After promotion
    // ends, the ordinary dictionary setter takes its own borrow.
    let store = || unsafe {
        object(destination).0.with_mut(|storage| {
            if let Storage::Json(view) = storage {
                *storage = view.writable_fields()?;
            }
            Ok::<_, Error>(())
        })?;
        dict_set(destination, key as Word, value as Word)
    };
    finish(store().map(|()| 1), 0)
}
