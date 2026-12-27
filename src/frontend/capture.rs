//! Stream raw parallel printer bytes to a host file while capture is active.

use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};

/// The action chosen for the destination file.
#[derive(Clone, Copy)]
pub(super) enum CaptureMode {
    New,
    Append,
    Overwrite,
}

pub(super) struct ParallelCapture {
    path: PathBuf,
    output: BufWriter<File>,
}

impl ParallelCapture {
    /// Open only the selected kind of destination. New files are exclusive.
    pub(super) fn open(path: PathBuf, mode: CaptureMode) -> io::Result<Self> {
        let open = || -> io::Result<File> {
            let mut options = OpenOptions::new();
            if !matches!(mode, CaptureMode::New) && !fs::metadata(&path)?.is_file() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Choose a regular file for the capture",
                ));
            }
            match mode {
                CaptureMode::New => options.write(true).create_new(true).open(&path),
                CaptureMode::Append => options.append(true).open(&path),
                CaptureMode::Overwrite => options.write(true).truncate(true).open(&path),
            }
        };
        let file = open().map_err(|error| capture_error(&path, error))?;
        Ok(Self {
            path,
            output: BufWriter::new(file),
        })
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    /// Publish the completed printer bytes from this frame in their original order.
    pub(super) fn record(&mut self, bytes: impl Iterator<Item = u8>) -> io::Result<()> {
        for byte in bytes {
            self.output
                .write_all(&[byte])
                .map_err(|error| capture_error(&self.path, error))?;
        }
        self.output
            .flush()
            .map_err(|error| capture_error(&self.path, error))
    }

    /// Flush the capture before releasing the file on stop or normal quit.
    pub(super) fn finish(mut self) -> io::Result<()> {
        self.output
            .flush()
            .and_then(|()| self.output.get_ref().sync_data())
            .map_err(|error| capture_error(&self.path, error))
    }
}

fn capture_error(path: &Path, error: io::Error) -> io::Error {
    io::Error::new(
        error.kind(),
        format!("Parallel capture {}: {error}", path.display()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_append_and_overwrite_preserve_raw_printer_bytes() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("printer output.prn");
        let first = [0x1b, 0, b'\r', b'\n'];
        let mut new = ParallelCapture::open(path.clone(), CaptureMode::New).unwrap();
        new.record(first.into_iter()).unwrap();
        new.finish().unwrap();
        let error = ParallelCapture::open(path.clone(), CaptureMode::New)
            .err()
            .unwrap();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&path).unwrap(), first);

        let mut append = ParallelCapture::open(path.clone(), CaptureMode::Append).unwrap();
        append.record([b'A', 0x0c].into_iter()).unwrap();
        append.finish().unwrap();
        assert_eq!(
            fs::read(&path).unwrap(),
            [0x1b, 0, b'\r', b'\n', b'A', 0x0c]
        );

        let mut overwrite = ParallelCapture::open(path.clone(), CaptureMode::Overwrite).unwrap();
        overwrite.record([0x80].into_iter()).unwrap();
        overwrite.finish().unwrap();
        assert_eq!(fs::read(path).unwrap(), [0x80]);
    }
}
