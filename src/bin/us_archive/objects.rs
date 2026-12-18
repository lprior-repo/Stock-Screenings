//! The database always identifies the original bytes. Compression is local
//! storage metadata and never changes the digest referenced by a filing.
use super::Result;
use flate2::{Compression, read::MultiGzDecoder, write::GzEncoder};
use screener::model::{sha256, validate_hash};
use std::{
    fs::{self, File},
    io::{BufReader, Read, Write},
    path::Path,
};

const MAX_OBJECT: u64 = 256 * 1024 * 1024;

pub(super) struct Objects<'a> {
    pub dir: &'a Path,
    pub gzip: bool,
}

impl Objects<'_> {
    pub fn read(&self, hash: &str, limit: u64) -> Result<Vec<u8>> {
        validate_hash(hash)?;
        let plain = self.dir.join(hash);
        let compressed = plain.with_extension("gz");
        let reader: Box<dyn Read> = match (plain.try_exists()?, compressed.try_exists()?) {
            (true, false) => Box::new(File::open(plain)?),
            (false, true) => Box::new(MultiGzDecoder::new(BufReader::new(File::open(compressed)?))),
            (true, true) => return Err(format!("ambiguous stored object {hash}").into()),
            (false, false) => return Err(format!("missing stored object {hash}").into()),
        };
        let limit = limit.min(MAX_OBJECT);
        let mut bytes = Vec::new();
        reader
            .take(limit.saturating_add(1))
            .read_to_end(&mut bytes)?;
        if u64::try_from(bytes.len())? > limit {
            return Err("expanded object exceeds limit".into());
        }
        if sha256(&bytes) != hash {
            return Err(format!("stored object digest mismatch {hash}").into());
        }
        Ok(bytes)
    }

    pub fn load(&self, hash: &str) -> Result<Vec<u8>> {
        self.read(hash, MAX_OBJECT)
    }

    pub fn put(&self, bytes: &[u8]) -> Result<String> {
        if u64::try_from(bytes.len())? > MAX_OBJECT {
            return Err("object exceeds storage limit".into());
        }
        fs::create_dir_all(self.dir)?;
        let hash = sha256(bytes);
        // Co-registrants can return identical bytes on concurrent requests.
        static WRITES: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _write = WRITES.lock().map_err(|_| "archive write lock poisoned")?;
        let plain = self.dir.join(&hash);
        let compressed = plain.with_extension("gz");
        if plain.try_exists()? || compressed.try_exists()? {
            self.load(&hash)?;
            return Ok(hash);
        }
        let dest = if self.gzip { compressed } else { plain };
        let tmp = self
            .dir
            .join(format!(".{hash}.{}.part", std::process::id()));
        let mut file = File::create_new(&tmp)?;
        let write = || -> Result<()> {
            if self.gzip {
                let mut encoder = GzEncoder::new(&mut file, Compression::fast());
                encoder.write_all(bytes)?;
                encoder.finish()?;
            } else {
                file.write_all(bytes)?;
            }
            file.sync_all()?;
            drop(file);
            fs::rename(&tmp, dest)?;
            #[cfg(unix)]
            File::open(self.dir)?.sync_all()?;
            Ok(())
        };
        if let Err(e) = write() {
            if tmp.try_exists()? {
                fs::remove_file(&tmp)?
            }
            return Err(e);
        }
        Ok(hash)
    }

    #[cfg(target_os = "linux")]
    pub fn check_space(&self, reserve_mib: u64) -> Result<()> {
        fs::create_dir_all(self.dir)?;
        let info = rustix::fs::fstatvfs(File::open(self.dir)?)?;
        let available = u128::from(info.f_bavail).saturating_mul(u128::from(info.f_frsize));
        if available < u128::from(reserve_mib).saturating_mul(1024 * 1024) {
            return Err(
                format!("storage below {reserve_mib} MiB reserve before next filing").into(),
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mixed_store_preserves_hash_and_detects_modified_bytes() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let raw = Objects {
            dir: tmp.path(),
            gzip: false,
        };
        let zipped = Objects {
            dir: tmp.path(),
            gzip: true,
        };
        let a = raw.put(b"one")?;
        let b = zipped.put(b"two")?;
        assert_eq!(a, zipped.put(b"one")?);
        assert_eq!(b, raw.put(b"two")?);
        assert_eq!(zipped.load(&a)?, b"one");
        assert_eq!(raw.load(&b)?, b"two");
        assert!(raw.read(&b, 2).is_err());
        assert!(raw.load("../bad").is_err());
        let path = tmp.path().join(&b).with_extension("gz");
        let mut f = File::options().append(true).open(&path)?;
        f.write_all(b"trailing garbage")?;
        drop(f);
        assert!(raw.load(&b).is_err());
        assert!(zipped.put(b"two").is_err());
        Ok(())
    }
    #[test]
    fn refuse_ambiguous_files_and_low_space() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let store = Objects {
            dir: tmp.path(),
            gzip: true,
        };
        let h = store.put(b"original")?;
        fs::write(store.dir.join(&h), b"original")?;
        assert!(store.load(&h).is_err());
        #[cfg(target_os = "linux")]
        assert!(store.check_space(u64::MAX).is_err());
        Ok(())
    }
}
