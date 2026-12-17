use std::borrow::Cow;
use std::io::{Read, Seek, Write};
use std::path::Path;

use anyhow::Result;

pub(crate) trait ReadSeek: Read + Seek {}
impl<T: Read + Seek> ReadSeek for T {}

pub(crate) trait Input {
    fn read(&self, path: &Path) -> Result<Cow<'_, [u8]>>;
    fn open(&self, path: &Path) -> Result<Box<dyn ReadSeek + '_>>;

    fn text(&self, path: &Path) -> Result<Cow<'_, str>> {
        Ok(match self.read(path)? {
            Cow::Borrowed(bytes) => Cow::Borrowed(std::str::from_utf8(bytes)?),
            Cow::Owned(bytes) => Cow::Owned(String::from_utf8(bytes)?),
        })
    }
}

#[cfg(not(target_family = "wasm"))]
pub(crate) struct Disk;

#[cfg(not(target_family = "wasm"))]
impl Input for Disk {
    fn read(&self, path: &Path) -> Result<Cow<'_, [u8]>> {
        Ok(Cow::Owned(std::fs::read(path)?))
    }

    fn open(&self, path: &Path) -> Result<Box<dyn ReadSeek + '_>> {
        Ok(Box::new(std::io::BufReader::new(std::fs::File::open(
            path,
        )?)))
    }
}

pub(crate) trait Output {
    fn write(
        &mut self,
        path: &Path,
        encode: impl FnOnce(&mut dyn Write) -> Result<()>,
    ) -> Result<()>;
}

#[cfg(not(target_family = "wasm"))]
impl Output for &Path {
    fn write(
        &mut self,
        path: &Path,
        encode: impl FnOnce(&mut dyn Write) -> Result<()>,
    ) -> Result<()> {
        let path = self.join(path);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut writer = std::io::BufWriter::new(std::fs::File::create(path)?);
        encode(&mut writer)?;
        writer.flush()?;
        Ok(())
    }
}

impl<W: Write + Seek> Output for zip::ZipWriter<W> {
    fn write(
        &mut self,
        path: &Path,
        encode: impl FnOnce(&mut dyn Write) -> Result<()>,
    ) -> Result<()> {
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        self.start_file_from_path(path, options)?;
        if let Err(error) = encode(self) {
            self.abort_file()?;
            return Err(error);
        }
        Ok(())
    }
}
