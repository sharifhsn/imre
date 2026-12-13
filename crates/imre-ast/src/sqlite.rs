//! Operations on a native SQLite connection. The compiler consumes or
//! discards each cursor before the statement returns.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Execute {
    Discard,
    One,
    All,
    Many,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Control {
    Commit,
    Rollback,
    Close,
}
