//! Host files used by mounted, writable disk images.

use std::fs::File;
use std::io::{self, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use tempfile::NamedTempFile;

pub(crate) struct MountedImage {
    path: PathBuf,
    pub(crate) file: File,
}

impl MountedImage {
    pub(crate) fn open(path: &Path) -> io::Result<Self> {
        let path = path.canonicalize()?;
        let file = File::options().read(true).write(true).open(&path)?;
        if !file.metadata()?.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Expected a regular disk image file",
            ));
        }
        file.try_lock()?;
        Ok(Self { path, file })
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn write_at(&mut self, offset: usize, bytes: &[u8]) -> io::Result<()> {
        self.file.seek(SeekFrom::Start(offset as u64))?;
        self.file.write_all(bytes)
    }

    /// Publish a new encoding only after the complete replacement is written.
    /// Lock its file handle before publishing it so a second writer can't mount it.
    pub(crate) fn rewrite(
        &self,
        write: impl FnOnce(&mut File) -> io::Result<()>,
    ) -> io::Result<File> {
        let directory = self.path.parent().expect("canonical file has a parent");
        let mut temporary = NamedTempFile::new_in(directory)?;
        temporary.as_file().try_lock()?;
        write(temporary.as_file_mut())?;
        temporary
            .as_file()
            .set_permissions(self.file.metadata()?.permissions())?;
        temporary.as_file().sync_all()?;
        Ok(temporary.persist(&self.path)?)
    }
}

pub(crate) fn image_error(path: &Path, error: io::Error) -> io::Error {
    io::Error::new(error.kind(), format!("{}: {error}", path.display()))
}
