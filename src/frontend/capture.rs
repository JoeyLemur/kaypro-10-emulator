//! Stream raw guest printer bytes to host files while captures are active.

use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};

/// The two printer outputs exposed by the frontend.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PrinterPort {
    Parallel,
    Serial,
}

impl PrinterPort {
    pub(super) const ALL: [Self; 2] = [Self::Parallel, Self::Serial];

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Parallel => "Parallel printer",
            Self::Serial => "Serial printer",
        }
    }
}

/// The action chosen for the destination file.
#[derive(Clone, Copy)]
pub(super) enum CaptureMode {
    New,
    Append,
    Overwrite,
}

pub(super) struct PrinterCapture {
    port: PrinterPort,
    path: PathBuf,
    output: BufWriter<File>,
}

impl PrinterCapture {
    /// Open only the selected kind of destination. New files are exclusive.
    pub(super) fn open(port: PrinterPort, path: PathBuf, mode: CaptureMode) -> io::Result<Self> {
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
        let file = open().map_err(|error| capture_error(port, &path, error))?;
        Ok(Self {
            port,
            path,
            output: BufWriter::new(file),
        })
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    /// Guard against one capture truncating a file already open in the other.
    pub(super) fn uses_file(&self, path: &Path) -> io::Result<bool> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;

            let opened = self.output.get_ref().metadata()?;
            let selected = fs::metadata(path)?;
            Ok((opened.dev(), opened.ino()) == (selected.dev(), selected.ino()))
        }
        #[cfg(not(unix))]
        {
            Ok(self.path == path
                || fs::canonicalize(path).ok().is_some_and(|selected| {
                    fs::canonicalize(&self.path).is_ok_and(|opened| opened == selected)
                }))
        }
    }

    /// Drain an endpoint every frame. An I/O error closes only its capture.
    pub(super) fn feed(
        capture: &mut Option<Self>,
        mut bytes: impl Iterator<Item = u8>,
    ) -> io::Result<()> {
        if let Some(file) = capture {
            let result = file.record(bytes.by_ref());
            if result.is_err() {
                *capture = None;
                bytes.for_each(drop);
            }
            result
        } else {
            bytes.for_each(drop);
            Ok(())
        }
    }

    /// Publish the completed printer bytes from this frame in their original order.
    fn record(&mut self, bytes: impl Iterator<Item = u8>) -> io::Result<()> {
        for byte in bytes {
            self.output
                .write_all(&[byte])
                .map_err(|error| capture_error(self.port, &self.path, error))?;
        }
        self.output
            .flush()
            .map_err(|error| capture_error(self.port, &self.path, error))
    }

    /// Flush the capture before releasing the file on stop or normal quit.
    pub(super) fn finish(mut self) -> io::Result<()> {
        self.output
            .flush()
            .and_then(|()| self.output.get_ref().sync_data())
            .map_err(|error| capture_error(self.port, &self.path, error))
    }
}

fn capture_error(port: PrinterPort, path: &Path, error: io::Error) -> io::Error {
    io::Error::new(
        error.kind(),
        format!("{} capture {}: {error}", port.label(), path.display()),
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
        let mut new =
            PrinterCapture::open(PrinterPort::Parallel, path.clone(), CaptureMode::New).unwrap();
        new.record(first.into_iter()).unwrap();
        new.finish().unwrap();
        let error = PrinterCapture::open(PrinterPort::Parallel, path.clone(), CaptureMode::New)
            .err()
            .unwrap();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&path).unwrap(), first);

        let mut append =
            PrinterCapture::open(PrinterPort::Serial, path.clone(), CaptureMode::Append).unwrap();
        append.record([b'A', 0x0c].into_iter()).unwrap();
        append.finish().unwrap();
        assert_eq!(
            fs::read(&path).unwrap(),
            [0x1b, 0, b'\r', b'\n', b'A', 0x0c]
        );

        let mut overwrite =
            PrinterCapture::open(PrinterPort::Serial, path.clone(), CaptureMode::Overwrite)
                .unwrap();
        overwrite.record([0x80].into_iter()).unwrap();
        overwrite.finish().unwrap();
        assert_eq!(fs::read(path).unwrap(), [0x80]);
    }
}
