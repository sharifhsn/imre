//! POSIX glob selectors. Directory snapshots own names and release the descriptor before yielding.

use crate::Word;
use regex_automata::meta::Regex;
use std::ffi::OsString;
use std::fs;

use super::{Error, Kind, Pattern, Result, Str, join, matching::glob_regex, snapshot};

enum Part {
    Literal(Str),
    Parent,
    Directory,
    Wild(NameMatch),
    Recursive(Option<Regex>),
}

enum NameMatch {
    Sensitive(Pattern),
    Folded(Regex),
}

impl NameMatch {
    fn matches(&self, name: &str) -> bool {
        match self {
            Self::Sensitive(pattern) => pattern.matches(name),
            Self::Folded(regex) => regex.is_match(name),
        }
    }
}

type Names = std::vec::IntoIter<OsString>;

// Each continuation can suspend while a later selector yields. Recursive scans
// visit all entries in their directory before popping the last discovered subdirectory.
enum Work {
    Select {
        path: Str,
        part: usize,
        known: bool,
    },
    Children {
        path: Str,
        part: usize,
        names: Names,
    },
    Descendants {
        part: usize,
        scan: Scan,
    },
}

struct Scan {
    root: Str,
    stack: Vec<Str>,
    entries: Option<(Str, Names)>,
}

fn string_name(name: OsString) -> Result<String> {
    name.into_string().map_err(|_| {
        Error::new(
            Kind::UnicodeDecodeError,
            "directory entry is not valid UTF-8",
        )
    })
}

fn is_dir(path: &str, follow: bool) -> bool {
    let metadata = if follow {
        fs::metadata(path)
    } else {
        fs::symlink_metadata(path)
    };
    metadata.is_ok_and(|info| info.is_dir())
}

impl Scan {
    fn new(root: Str) -> Self {
        Self {
            stack: vec![root.clone()],
            entries: None,
            root,
        }
    }

    fn next(&mut self, follow: bool) -> Result<Option<(Str, bool)>> {
        loop {
            if let Some((dir, entries)) = &mut self.entries
                && let Some(name) = entries.next()
            {
                let path = join(dir, &string_name(name)?);
                let directory = is_dir(&path, follow);
                if directory {
                    self.stack.push(path.clone());
                }
                return Ok(Some((path, directory)));
            }
            let Some(dir) = self.stack.pop() else {
                return Ok(None);
            };
            let entries = snapshot(&dir)?.into_iter();
            self.entries = Some((dir, entries));
        }
    }

    fn relative<'a>(&self, path: &'a str) -> &'a str {
        if path == self.root.as_str() {
            ""
        } else if self.root == "." {
            path
        } else {
            path.strip_prefix(self.root.as_str())
                .unwrap()
                .trim_start_matches('/')
        }
    }
}

pub(in crate::objects) struct Glob {
    parts: Vec<Part>,
    follow: bool,
    stack: Vec<Work>,
}

impl Glob {
    pub(super) fn new<const DEFAULT: bool>(
        root: Str,
        pattern: &str,
        case: Word,
        follow: bool,
        recursive: bool,
    ) -> Result<Self> {
        if pattern.starts_with('/') {
            return Err(Error::new(
                Kind::NotImplementedError,
                "Non-relative patterns are unsupported",
            ));
        }
        let mut input = Vec::new();
        if recursive {
            input.push("**");
        }
        input.extend(pattern.split('/').filter(|s| !s.is_empty() && *s != "."));
        if input.is_empty() {
            return Err(Error::new(
                Kind::ValueError,
                format!("Unacceptable pattern: '{pattern}'"),
            ));
        }
        if pattern.ends_with('/') || (recursive && pattern.is_empty()) {
            input.push("");
        }
        // Default POSIX globs never compile a regex. Keep that constructor
        // independently linkable so they don't pull in the regex engine.
        let (case, follow) = if DEFAULT { (0, false) } else { (case, follow) };
        let sensitive = case != 1;
        let mut input = input.into_iter().peekable();
        let mut parts = Vec::new();
        while let Some(part) = input.next() {
            parts.push(match part {
                "" => Part::Directory,
                ".." => Part::Parent,
                "**" => {
                    while input.next_if(|s| *s == "**").is_some() {}
                    if follow && input.peek().is_some_and(|s| !matches!(*s, "" | "." | "..")) {
                        let mut tail = vec!["**"];
                        while let Some(next) = input.next_if(|s| !matches!(*s, "" | "." | "..")) {
                            tail.push(next);
                        }
                        Part::Recursive(Some(glob_regex(&tail.join("/"), sensitive, true, '/')?))
                    } else {
                        Part::Recursive(None)
                    }
                }
                literal if case == 0 && !literal.contains(['*', '?', '[']) => {
                    Part::Literal(literal.into())
                }
                pattern if sensitive => {
                    Part::Wild(NameMatch::Sensitive(Pattern::component(pattern)))
                }
                pattern => Part::Wild(NameMatch::Folded(glob_regex(pattern, false, false, '/')?)),
            });
        }
        Ok(Self {
            parts,
            follow,
            stack: vec![Work::Select {
                path: root,
                part: 0,
                known: false,
            }],
        })
    }

    pub(super) fn next(&mut self) -> Result<Option<Str>> {
        while let Some(work) = self.stack.pop() {
            match work {
                Work::Select { path, part, known } => {
                    let Some(selector) = self.parts.get(part) else {
                        if known || fs::symlink_metadata(path.as_str()).is_ok() {
                            return Ok(Some(path));
                        }
                        continue;
                    };
                    match selector {
                        Part::Literal(literal) => self.stack.push(Work::Select {
                            path: join(&path, literal),
                            part: part + 1,
                            known: false,
                        }),
                        Part::Parent => self.stack.push(Work::Select {
                            path: join(&path, ".."),
                            part: part + 1,
                            known,
                        }),
                        Part::Directory if known || is_dir(&path, true) => return Ok(Some(path)),
                        Part::Directory => (),
                        Part::Wild(_) => {
                            let names = snapshot(&path)?.into_iter();
                            self.stack.push(Work::Children { path, part, names });
                        }
                        Part::Recursive(filter) => {
                            self.stack.push(Work::Descendants {
                                part,
                                scan: Scan::new(path.clone()),
                            });
                            // ** can match zero components. Run the remaining selectors
                            // before scanning, even when this directory may not exist.
                            if filter.as_ref().is_none_or(|f| f.is_match("")) {
                                if part + 1 < self.parts.len() {
                                    self.stack.push(Work::Select {
                                        path,
                                        part: part + 1,
                                        known,
                                    });
                                } else if known || is_dir(&path, true) {
                                    return Ok(Some(path));
                                }
                            }
                        }
                    }
                }
                Work::Children {
                    path,
                    part,
                    mut names,
                } => {
                    let Part::Wild(pattern) = &self.parts[part] else {
                        unreachable!()
                    };
                    for name in names.by_ref() {
                        let name = string_name(name)?;
                        if !pattern.matches(&name) {
                            continue;
                        }
                        let child = join(&path, &name);
                        if part + 1 < self.parts.len() && !is_dir(&child, true) {
                            continue;
                        }
                        self.stack.push(Work::Children { path, part, names });
                        self.stack.push(Work::Select {
                            path: child,
                            part: part + 1,
                            known: true,
                        });
                        break;
                    }
                }
                Work::Descendants { part, mut scan } => {
                    let Part::Recursive(filter) = &self.parts[part] else {
                        unreachable!()
                    };
                    while let Some((path, dir)) = scan.next(self.follow)? {
                        if (part + 1 < self.parts.len() && !dir)
                            || filter
                                .as_ref()
                                .is_some_and(|f| !f.is_match(scan.relative(&path)))
                        {
                            continue;
                        }
                        self.stack.push(Work::Descendants { part, scan });
                        self.stack.push(Work::Select {
                            path,
                            part: part + 1,
                            known: true,
                        });
                        break;
                    }
                }
            }
        }
        Ok(None)
    }
}

/// Module glob follows directory links, skips hidden names by default and
/// preserves spelling (including "./"). Visit a directory's matches before
/// descending into its children in scandir order.
fn glob_names(
    prefix: &str,
    leaf: &str,
    recursive: bool,
    hidden: bool,
) -> Result<crate::ObjectOwner> {
    use crate::{StrOwner, objects::words::Words};
    use rustix::fs::FileType;
    let pattern = Pattern::component(leaf);
    let literal = matches!(&pattern, Pattern::Literal(_));
    let mut matches = Words::new(3);
    let mut append = |path: String| {
        matches
            .values
            .push(StrOwner::into_raw(StrOwner::new(Str::from(path))) as Word);
    };
    let mut stack = vec![prefix.to_owned()];
    while let Some(prefix) = stack.pop() {
        if literal {
            // lexists includes broken links and avoids reading the directory.
            let path = format!("{prefix}{leaf}");
            if fs::symlink_metadata(&path).is_ok() {
                append(path);
            }
            if !recursive {
                continue;
            }
        }
        let root = if prefix.is_empty() { "." } else { &prefix };
        let start = stack.len();
        super::check_directory_path(root)?;
        let entries = crate::objects::os::directory_entry_types(root).unwrap_or_default();
        for (name, kind) in entries {
            let name = string_name(name)?;
            let visible = hidden || !name.starts_with('.');
            if !literal && (visible || leaf.starts_with('.')) && pattern.matches(&name) {
                append(format!("{prefix}{name}"));
            }
            if recursive && visible {
                let descend = match kind {
                    FileType::Directory => true,
                    FileType::Symlink | FileType::Unknown => {
                        is_dir(&format!("{prefix}{name}"), true)
                    }
                    _ => false,
                };
                if descend {
                    stack.push(format!("{prefix}{name}/"));
                }
            }
        }
        stack[start..].reverse();
    }
    Ok(matches.into_object())
}

/// # Safety
/// Both operands borrow rooted strings. The prefix is empty or ends in '/'.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_glob_names(
    prefix: *const Str,
    leaf: *const Str,
    recursive: u32,
    hidden: u32,
) -> *const super::Object {
    // SAFETY: no callbacks can release the inputs during the directory scan.
    let result = unsafe { glob_names(&*prefix, &*leaf, recursive != 0, hidden != 0) };
    super::finish(result.map(crate::ObjectOwner::into_raw), std::ptr::null())
}
