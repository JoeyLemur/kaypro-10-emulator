//! Stream raw guest printer bytes to host files while captures are active.

use std::fs::{File, OpenOptions};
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
    /// Open without truncation, compare open handles, then apply the operation.
    pub(super) fn open<'a>(
        port: PrinterPort,
        path: PathBuf,
        mode: CaptureMode,
        active: impl IntoIterator<Item = &'a Self>,
    ) -> io::Result<Self> {
        let open = || -> io::Result<File> {
            let mut options = OpenOptions::new();
            // Reject special files before opening them, which could otherwise
            // block on a FIFO. Validate the opened handle again below.
            if !matches!(mode, CaptureMode::New) && !std::fs::metadata(&path)?.is_file() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Choose a regular file for the capture",
                ));
            }
            match mode {
                CaptureMode::New => {
                    options.write(true).create_new(true);
                }
                CaptureMode::Append => {
                    options.append(true);
                }
                CaptureMode::Overwrite => {
                    options.write(true);
                }
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;

                // The pathname may change between the metadata check and open.
                options.custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY);
            }
            let file = options.open(&path)?;
            if !file.metadata()?.is_file() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Choose a regular file for the capture",
                ));
            }
            // create_new cannot refer to an already-open file.
            if !matches!(mode, CaptureMode::New) {
                for capture in active {
                    if file_identity(&file)? == file_identity(capture.output.get_ref())? {
                        return Err(io::Error::new(
                            io::ErrorKind::AlreadyExists,
                            "File is already open for printer capture",
                        ));
                    }
                }
            }
            if matches!(mode, CaptureMode::Overwrite) {
                file.set_len(0)?;
            }
            Ok(file)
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

/// Identify the opened file itself, including when its name has changed.
#[cfg(unix)]
fn file_identity(file: &File) -> io::Result<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;

    let metadata = file.metadata()?;
    Ok((metadata.dev(), metadata.ino()))
}

#[cfg(windows)]
fn file_identity(file: &File) -> io::Result<(u64, [u8; 16])> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ID_INFO, FileIdInfo, GetFileInformationByHandleEx,
    };

    let mut information = FILE_ID_INFO::default();
    // The file owns a live Windows handle and the output struct is initialized
    // and valid for the duration of the call.
    let success = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileIdInfo,
            (&mut information as *mut FILE_ID_INFO).cast(),
            std::mem::size_of::<FILE_ID_INFO>() as u32,
        )
    };
    if success == 0 {
        return Err(io::Error::last_os_error());
    }
    if information.FileId.Identifier == [0; 16] {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Filesystem does not provide a usable file identity",
        ));
    }
    Ok((
        information.VolumeSerialNumber,
        information.FileId.Identifier,
    ))
}

#[cfg(not(any(unix, windows)))]
fn file_identity(_: &File) -> io::Result<(u64, u64)> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "File identity is unavailable on this platform",
    ))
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
    use std::fs;

    #[cfg(any(unix, windows))]
    #[test]
    fn rejects_hardlink_to_open_capture_after_rename_and_replacement() {
        let directory = tempfile::tempdir().unwrap();
        let original = directory.path().join("original.prn");
        let renamed = directory.path().join("renamed.prn");
        let alias = directory.path().join("alias.prn");
        let mut capture = PrinterCapture::open(
            PrinterPort::Parallel,
            original.clone(),
            CaptureMode::New,
            [],
        )
        .unwrap();
        capture.record(b"original output".iter().copied()).unwrap();
        fs::rename(&original, &renamed).unwrap();
        fs::hard_link(&renamed, &alias).unwrap();
        fs::write(&original, b"replacement").unwrap();

        for mode in [CaptureMode::Overwrite, CaptureMode::Append] {
            let error = PrinterCapture::open(PrinterPort::Serial, alias.clone(), mode, [&capture])
                .err()
                .unwrap();
            assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
            assert_eq!(fs::read(&renamed).unwrap(), b"original output");
            assert_eq!(fs::read(&alias).unwrap(), b"original output");
        }
        let replacement = PrinterCapture::open(
            PrinterPort::Serial,
            original.clone(),
            CaptureMode::Append,
            [&capture],
        )
        .unwrap();
        replacement.finish().unwrap();
        capture.record(b" continued".iter().copied()).unwrap();
        capture.finish().unwrap();
        assert_eq!(fs::read(renamed).unwrap(), b"original output continued");
        assert_eq!(fs::read(original).unwrap(), b"replacement");
    }

    #[test]
    fn new_append_and_overwrite_preserve_raw_printer_bytes() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("printer output.prn");
        let first = [0x1b, 0, b'\r', b'\n'];
        let mut new =
            PrinterCapture::open(PrinterPort::Parallel, path.clone(), CaptureMode::New, [])
                .unwrap();
        new.record(first.into_iter()).unwrap();
        new.finish().unwrap();
        let error = PrinterCapture::open(PrinterPort::Parallel, path.clone(), CaptureMode::New, [])
            .err()
            .unwrap();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&path).unwrap(), first);

        let mut append =
            PrinterCapture::open(PrinterPort::Serial, path.clone(), CaptureMode::Append, [])
                .unwrap();
        append.record([b'A', 0x0c].into_iter()).unwrap();
        append.finish().unwrap();
        assert_eq!(
            fs::read(&path).unwrap(),
            [0x1b, 0, b'\r', b'\n', b'A', 0x0c]
        );

        let mut overwrite = PrinterCapture::open(
            PrinterPort::Serial,
            path.clone(),
            CaptureMode::Overwrite,
            [],
        )
        .unwrap();
        overwrite.record([0x80].into_iter()).unwrap();
        overwrite.finish().unwrap();
        assert_eq!(fs::read(path).unwrap(), [0x80]);
    }
}
