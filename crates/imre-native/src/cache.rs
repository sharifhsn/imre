//! A trusted local object store. A request always regenerates the
//! translation and links against current libraries. Missing evidence,
//! unfamiliar drivers and I/O failures leave the direct path available.
use super::{Invocation, Scratch, compiler, feed, timing};
use sha2::{Digest, Sha256};
use std::env;
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Instant, SystemTime};

mod toolchain;

const LIMIT: u64 = 256 << 20;
const MAX_ENTRY: u64 = 64 << 20;
const CHECKSUM: usize = 32;

#[derive(Default)]
struct Key(Sha256);
impl Key {
    fn add(&mut self, bytes: &[u8]) {
        self.0.update((bytes.len() as u64).to_le_bytes());
        self.0.update(bytes);
    }

    fn arg(&mut self, arg: &OsStr) {
        self.add(arg.as_encoded_bytes())
    }

    fn file(&mut self, path: &Path) -> io::Result<()> {
        let mut file = File::open(path)?;
        let len = file.metadata()?.len();
        self.0.update(len.to_le_bytes());
        let mut buf = [0u8; 64 * 1024];
        let mut remaining = len;
        while remaining > 0 {
            let n = file.read(&mut buf)?;
            if n == 0 || n as u64 > remaining {
                return Err(io::Error::other("input changed while hashing"));
            }
            self.0.update(&buf[..n]);
            remaining -= n as u64;
        }
        Ok(())
    }

    fn finish(self) -> String {
        use std::fmt::Write as _;
        let mut name = String::with_capacity(64);
        for byte in self.0.finalize() {
            write!(name, "{byte:02x}").unwrap();
        }
        name
    }
}

/// Entries are immutable after publication. Check the association
/// with the lookup key as well as the bytes against accidental corruption.
/// This is not a trust boundary. Use a private directory on a local disk.
struct Store {
    dir: PathBuf,
    limit: u64,
}
impl Store {
    fn open(root: &Path, limit: u64) -> io::Result<Self> {
        let dir = root.join("imre-native-v1");
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir)?;
        let meta = dir.symlink_metadata()?;
        if !meta.is_dir() || meta.mode() & 0o077 != 0 {
            return Err(io::Error::other("expected a private cache directory"));
        }
        Ok(Self { dir, limit })
    }

    fn file(&self, key: &str) -> PathBuf {
        self.dir.join(format!("{key}.bin"))
    }

    fn checksum(key: &str, data: &[u8]) -> [u8; CHECKSUM] {
        let mut h = Sha256::new();
        h.update(key.as_bytes());
        h.update(data);
        h.finalize().into()
    }

    fn read(&self, key: &str) -> Option<Vec<u8>> {
        let path = self.file(key);
        let meta = path.symlink_metadata().ok()?;
        if !meta.is_file() || meta.len() > MAX_ENTRY {
            return None;
        }
        let file = File::open(path).ok()?;
        let mut check = [0; CHECKSUM];
        let mut input = (&file).take(MAX_ENTRY + 1);
        input.read_exact(&mut check).ok()?;
        let mut bytes = Vec::with_capacity(meta.len() as usize);
        input.read_to_end(&mut bytes).ok()?;
        if bytes.is_empty() || check != Self::checksum(key, &bytes) {
            return None;
        }
        // A concurrent eviction never invalidates this private copy.
        let _ = file.set_modified(SystemTime::now());
        Some(bytes)
    }

    fn write(&self, key: &str, data: &[u8]) -> io::Result<()> {
        let n = data.len() as u64 + CHECKSUM as u64;
        if data.is_empty() || n > self.limit.min(MAX_ENTRY) {
            return Ok(());
        }
        let stage = Scratch::new(&self.dir).map_err(io::Error::other)?;
        let tmp = stage.0.join("entry");
        let mut file = File::create(&tmp)?;
        file.write_all(&Self::checksum(key, data))?;
        file.write_all(data)?;
        drop(file);
        // The lock covers only publication and eviction, never compilation.
        let lock = File::open(&self.dir)?;
        lock.lock()?;
        let dest = self.file(key);
        fs::rename(tmp, &dest)?;
        self.trim(&dest, n)
    }

    fn trim(&self, dest: &Path, n: u64) -> io::Result<()> {
        let mut total = n;
        let mut entries = Vec::new();
        for entry in fs::read_dir(&self.dir)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(key) = name.to_str().and_then(|s| s.strip_suffix(".bin")) else {
                continue;
            };
            if key.len() != 64
                || !key.bytes().all(|c| c.is_ascii_hexdigit())
                || entry.path() == dest
            {
                continue;
            }
            let meta = entry.metadata()?;
            if !meta.is_file() {
                continue;
            }
            total = total.saturating_add(meta.len());
            entries.push((meta.modified()?, meta.len(), entry.path()));
        }
        if total > self.limit {
            entries.sort_unstable();
            for (_, size, path) in entries {
                fs::remove_file(path)?;
                total = total.saturating_sub(size);
                if total <= self.limit * 7 / 8 {
                    break;
                }
            }
        }
        Ok(())
    }
}

// Keep the raw C or C++ input for code generation. Compiling -E output
// as a new translation changes debug data and can change object bytes.
// Preprocessing is only a dependency probe, including newly shadowed
// headers that a previously recorded list of paths would miss.
fn object_key(job: &Invocation<'_>, store: &Store, stage: &Path) -> io::Result<String> {
    let mut key = Key::default();
    key.add(b"imre native object v1");
    key.add(job.policy.as_bytes());
    key.add(job.c.as_bytes());
    key.arg(env::current_dir()?.as_os_str());
    let mut object = object_command(job);
    key.arg(object.get_program());
    for arg in object.get_args() {
        key.arg(arg);
    }
    for lib in job.libraries {
        key.add(lib.as_bytes());
    }
    toolchain::identify(&mut key, store, &mut object)?;
    let cpp = stage.join("headers");
    let mut pre = compiler(job);
    pre.arg("-E")
        .stdout(File::create(&cpp)?)
        .stderr(Stdio::null());
    feed(&mut pre, job)?;
    key.file(&cpp)?;
    Ok(key.finish())
}

fn object_command(job: &Invocation<'_>) -> Command {
    let mut cc = compiler(job);
    cc.args(["-c", "-o", "-"]);
    cc
}

fn compile(job: &Invocation<'_>, stage: &Path, path: &Path) -> io::Result<()> {
    let diagnostics = stage.join("diagnostics");
    let mut cc = object_command(job);
    cc.stdout(File::create(path)?)
        .stderr(File::create(&diagnostics)?);
    feed(&mut cc, job)?;
    if diagnostics.metadata()?.len() != 0 {
        // Preserve warnings through the direct driver. Never publish
        // objects whose reuse would suppress a diagnostic.
        return Err(io::Error::other("compiler emitted diagnostics"));
    }
    Ok(())
}

pub(super) fn link(
    job: &Invocation<'_>,
    dir: &Path,
    stage: &Path,
    output: &Path,
) -> io::Result<bool> {
    let start = Instant::now();
    let store = Store::open(dir, LIMIT)?;
    let key = object_key(job, &store, stage)?;
    let object = stage.join("code.o");
    let cached = store.read(&key);
    timing("cache_lookup", start);
    let hit = cached.is_some();
    if let Some(bytes) = cached {
        fs::write(&object, &bytes)?;
    } else {
        let start = Instant::now();
        compile(job, stage, &object)?;
        timing("native_compile", start);
    }
    let start = Instant::now();
    let linked = Command::new(job.clang)
        .arg(&object)
        .arg("-Wl,--gc-sections")
        .args(job.libraries)
        .arg("-o")
        .arg(output)
        .output()?;
    if !linked.status.success() || !linked.stderr.is_empty() || !linked.stdout.is_empty() {
        return Err(io::Error::other("separate link failed"));
    }
    timing("native_link", start);
    if !hit && object.metadata()?.len() <= MAX_ENTRY {
        // Never publish under a stale key if the dependency probe changed
        // during compilation. This cost is confined to misses.
        let start = Instant::now();
        if let Ok(after) = object_key(job, &store, stage)
            && after == key
            && let Ok(bytes) = fs::read(&object)
            && let Err(error) = store.write(&key, &bytes)
            && env::var_os("IMRE_TIMINGS").is_some()
        {
            eprintln!("native_cache_write_failed={error}");
        }
        timing("cache_publish", start);
    }
    Ok(hit)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(value: u8) -> String {
        let mut key = Key::default();
        key.add(&[value]);
        key.finish()
    }

    #[test]
    fn length_framing_matters() {
        let mut a = Key::default();
        let mut b = Key::default();
        for x in ["abc", "def"] {
            a.add(x.as_bytes());
        }
        for x in ["ab", "cdef"] {
            b.add(x.as_bytes());
        }
        assert_ne!(a.finish(), b.finish());
    }

    #[test]
    fn detects_cross_key_substitution_corruption_and_truncation() {
        let root = Scratch::new(&env::temp_dir()).unwrap();
        let cache = Store::open(root.path(), LIMIT).unwrap();
        let a = name(1);
        let b = name(2);
        cache.write(&a, b"object").unwrap();
        let path = cache.file(&a);
        fs::copy(&path, cache.file(&b)).unwrap();
        assert!(cache.read(&b).is_none());
        assert_eq!(cache.read(&a).as_deref(), Some(&b"object"[..]));
        let mut data = fs::read(&path).unwrap();
        data[CHECKSUM] ^= 1;
        fs::write(&path, data).unwrap();
        assert!(cache.read(&a).is_none());
        fs::write(&path, b"broken").unwrap();
        assert!(cache.read(&a).is_none());
    }

    #[test]
    fn eviction_preserves_recent_entries_and_unrelated_files() {
        let root = Scratch::new(&env::temp_dir()).unwrap();
        let cache = Store::open(root.path(), 3 * 40).unwrap();
        fs::write(cache.dir.join("keep.bin"), b"outside").unwrap();
        for i in 0..3 {
            cache.write(&name(i), &[i; 8]).unwrap();
            File::open(cache.file(&name(i)))
                .unwrap()
                .set_modified(
                    SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(u64::from(i) + 1),
                )
                .unwrap();
        }
        assert!(cache.read(&name(0)).is_some());
        cache.write(&name(3), &[3; 8]).unwrap();
        assert!(cache.read(&name(0)).is_some());
        assert!(cache.read(&name(1)).is_none());
        assert!(cache.read(&name(3)).is_some());
        assert_eq!(fs::read(cache.dir.join("keep.bin")).unwrap(), b"outside");
    }

    #[test]
    fn concurrent_producers_publish_whole_objects() {
        let root = Scratch::new(&env::temp_dir()).unwrap();
        let cache = Store::open(root.path(), LIMIT).unwrap();
        std::thread::scope(|s| {
            for i in 0..8 {
                let cache = &cache;
                s.spawn(move || {
                    cache.write(&name(1), &[i; 1024]).unwrap();
                    let blob = cache.read(&name(1)).unwrap();
                    assert_eq!(blob.len(), 1024);
                    assert!(blob.iter().all(|&b| b == blob[0]));
                });
            }
        });
    }
}
