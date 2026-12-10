//! Project directory handles on Windows, where reparse points include junctions.

use std::ffi::{OsStr, OsString};
use std::fs::{File, Metadata, OpenOptions};
use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::Arc;

use windows_sys::Wdk::Foundation::OBJECT_ATTRIBUTES;
use windows_sys::Wdk::Storage::FileSystem::{
    FILE_DIRECTORY_FILE, FILE_NAMES_INFORMATION, FILE_NON_DIRECTORY_FILE, FILE_OPEN,
    FILE_OPEN_FOR_BACKUP_INTENT, FILE_OPEN_REPARSE_POINT, FILE_SYNCHRONOUS_IO_NONALERT,
    FileNamesInformation, NtCreateFile, NtQueryDirectoryFile,
};
use windows_sys::Win32::Foundation::{
    HANDLE, NTSTATUS, OBJ_CASE_INSENSITIVE, RtlNtStatusToDosError, STATUS_FILE_IS_A_DIRECTORY,
    STATUS_NO_MORE_FILES, STATUS_NO_SUCH_FILE, STATUS_NOT_A_DIRECTORY, UNICODE_STRING,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_GENERIC_READ, FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, SYNCHRONIZE,
};
use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;

use super::{Kind, OpenProblem};

/// A project folder held open. Every child is opened relative to this handle,
/// never by a path, so a folder swapped for a junction after it was accepted
/// cannot redirect the search elsewhere (§17.3).
pub(super) struct Directory {
    held: Arc<Held>,
}

struct Held {
    file: File,
    _parent: Option<Arc<Self>>,
}

impl Directory {
    /// Opens the project folder by its path, following links and junctions in it
    /// and above it (§17.3).
    pub(super) fn root(path: &Path) -> Result<Self, OpenProblem> {
        let path = std::path::absolute(path)?;
        let file = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(&path)?;
        if !file.metadata()?.is_dir() {
            return Err(OpenProblem::NonRegular);
        }
        Ok(Self {
            held: Arc::new(Held {
                file,
                _parent: None,
            }),
        })
    }

    pub(super) fn open_dir(&self, name: &OsStr) -> Result<Self, OpenProblem> {
        let file = self.open_child(name, FILE_GENERIC_READ, FILE_DIRECTORY_FILE)?;
        if kind(&file.metadata()?) != Kind::Directory {
            return Err(OpenProblem::NonRegular);
        }
        Ok(Self {
            held: Arc::new(Held {
                file,
                _parent: Some(Arc::clone(&self.held)),
            }),
        })
    }

    pub(super) fn open_file(&self, name: &OsStr) -> Result<(File, Metadata), OpenProblem> {
        let file = self.open_child(name, FILE_GENERIC_READ, FILE_NON_DIRECTORY_FILE)?;
        let metadata = file.metadata()?;
        if !regular(&metadata) {
            return Err(OpenProblem::NonRegular);
        }
        Ok((file, metadata))
    }

    pub(super) fn kind(&self, name: &OsStr) -> io::Result<Kind> {
        let file = self
            .open_child(name, FILE_READ_ATTRIBUTES | SYNCHRONIZE, 0)
            .map_err(|problem| match problem {
                OpenProblem::Io(error) => error,
                OpenProblem::NonRegular => io::ErrorKind::InvalidData.into(),
            })?;
        Ok(kind(&file.metadata()?))
    }

    pub(super) fn entries(&self) -> io::Result<Entries> {
        let mut entries = Entries {
            held: Arc::clone(&self.held),
            buffer: vec![0; BUFFER_WORDS],
            offset: 0,
            pending: false,
            restart: true,
            done: false,
        };
        entries.fill()?;
        Ok(entries)
    }

    /// Opens the child `name` of this folder relative to its handle. A link,
    /// junction or other reparse point is opened as itself, never followed, so
    /// the caller sees its attributes.
    fn open_child(&self, name: &OsStr, access: u32, options: u32) -> Result<File, OpenProblem> {
        let wide: Vec<u16> = name.encode_wide().collect();
        // One plain name: no separator, drive or stream colon, `.` or `..`.
        let plain = !wide.is_empty()
            && wide
                .iter()
                .all(|&unit| !matches!(unit, 0 | 0x2f | 0x3a | 0x5c))
            && wide != [0x2e]
            && wide != [0x2e, 0x2e];
        let length = u16::try_from(wide.len() * 2).ok().filter(|_| plain);
        let Some(length) = length else {
            return Err(
                io::Error::new(io::ErrorKind::InvalidInput, "not a single file name").into(),
            );
        };
        let string = UNICODE_STRING {
            Length: length,
            MaximumLength: length,
            Buffer: wide.as_ptr().cast_mut(),
        };
        let attributes = OBJECT_ATTRIBUTES {
            Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
            RootDirectory: self.held.file.as_raw_handle(),
            ObjectName: &raw const string,
            Attributes: OBJ_CASE_INSENSITIVE,
            SecurityDescriptor: null(),
            SecurityQualityOfService: null(),
        };
        let mut handle: HANDLE = null_mut();
        let mut block = IO_STATUS_BLOCK::default();
        // SAFETY: every pointer is to a live local, `string` and `wide` outlive
        // the call, and the root handle is held by `self`.
        let status = unsafe {
            NtCreateFile(
                &raw mut handle,
                access,
                &raw const attributes,
                &raw mut block,
                null(),
                0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                FILE_OPEN,
                options
                    | FILE_OPEN_REPARSE_POINT
                    | FILE_SYNCHRONOUS_IO_NONALERT
                    | FILE_OPEN_FOR_BACKUP_INTENT,
                null(),
                0,
            )
        };
        if status < 0 {
            return Err(match status {
                STATUS_NOT_A_DIRECTORY | STATUS_FILE_IS_A_DIRECTORY => OpenProblem::NonRegular,
                status => status_error(status).into(),
            });
        }
        // SAFETY: the call succeeded, so `handle` is a new handle that nothing
        // else owns.
        Ok(File::from(unsafe { OwnedHandle::from_raw_handle(handle) }))
    }
}

/// The error for a failed NT call, as the Win32 error the standard library
/// would have reported.
fn status_error(status: NTSTATUS) -> io::Error {
    // SAFETY: a pure conversion of the status code.
    let code = unsafe { RtlNtStatusToDosError(status) };
    io::Error::from_raw_os_error(code as i32)
}

fn kind(metadata: &Metadata) -> Kind {
    if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        Kind::Other
    } else if metadata.is_file() {
        Kind::Regular
    } else if metadata.is_dir() {
        Kind::Directory
    } else {
        Kind::Other
    }
}

pub(super) fn open_lock(path: &Path, options: &mut OpenOptions) -> io::Result<File> {
    let file = options
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    if !regular(&file.metadata()?) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a regular lock file",
        ));
    }
    Ok(file)
}

pub(super) fn real_directory(metadata: &Metadata) -> bool {
    kind(metadata) == Kind::Directory
}

pub(super) fn regular(metadata: &Metadata) -> bool {
    kind(metadata) == Kind::Regular
}

/// The size of the buffer a directory read fills, in `u64`s so that every
/// record in it is aligned.
const BUFFER_WORDS: usize = 2048;

/// The names in a folder, read through the folder's own handle.
pub(super) struct Entries {
    held: Arc<Held>,
    buffer: Vec<u64>,
    /// The byte offset of the next record in `buffer`.
    offset: usize,
    /// Whether `buffer` still holds records.
    pending: bool,
    restart: bool,
    done: bool,
}

impl Entries {
    /// Reads the next batch of records; `false` when there are no more.
    fn fill(&mut self) -> io::Result<bool> {
        let mut block = IO_STATUS_BLOCK::default();
        // SAFETY: the buffer is live, aligned for the record, and its byte
        // length is passed; the handle is held by `self.held`.
        let status = unsafe {
            NtQueryDirectoryFile(
                self.held.file.as_raw_handle(),
                null_mut(),
                None,
                null(),
                &raw mut block,
                self.buffer.as_mut_ptr().cast(),
                (self.buffer.len() * size_of::<u64>()) as u32,
                FileNamesInformation,
                false,
                null(),
                self.restart,
            )
        };
        self.restart = false;
        match status {
            STATUS_NO_MORE_FILES | STATUS_NO_SUCH_FILE => Ok(false),
            status if status < 0 => Err(status_error(status)),
            _ => {
                self.offset = 0;
                self.pending = true;
                Ok(true)
            }
        }
    }
}

impl Iterator for Entries {
    type Item = io::Result<OsString>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if self.pending {
                let base = self.buffer.as_ptr().cast::<u8>();
                // SAFETY: `offset` is the start of a record that the system
                // wrote inside `buffer`, aligned to 8 bytes, with its name
                // of `FileNameLength` bytes after the header.
                let (next, name) = unsafe {
                    let record = base.add(self.offset).cast::<FILE_NAMES_INFORMATION>();
                    let length = (*record).FileNameLength as usize / 2;
                    let units = std::slice::from_raw_parts(
                        (&raw const (*record).FileName).cast::<u16>(),
                        length,
                    );
                    (
                        (*record).NextEntryOffset as usize,
                        OsString::from_wide(units),
                    )
                };
                if next == 0 {
                    self.pending = false;
                } else {
                    self.offset += next;
                }
                if name == "." || name == ".." {
                    continue;
                }
                return Some(Ok(name));
            }
            if self.done {
                return None;
            }
            match self.fill() {
                Ok(true) => {}
                Ok(false) => {
                    self.done = true;
                    return None;
                }
                Err(error) => {
                    self.done = true;
                    return Some(Err(error));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    /// Makes `link` a junction to the folder `target`.
    fn junction(link: &Path, target: &Path) {
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .status()
            .unwrap();
        assert!(status.success());
    }

    #[test]
    fn a_child_swapped_for_a_junction_after_its_folder_was_held_is_refused() {
        let root = mora_test_support::Scratch::in_temp("windows-held-junction");
        fs::create_dir_all(root.join("src/sub")).unwrap();
        fs::create_dir(root.join("outside")).unwrap();
        fs::write(root.join("outside/Outside.mr"), "return 0;").unwrap();
        let src = Directory::root(&root)
            .unwrap()
            .open_dir("src".as_ref())
            .unwrap();
        fs::remove_dir(root.join("src/sub")).unwrap();
        junction(&root.join("src/sub"), &root.join("outside"));
        let name = OsStr::new("sub");
        assert!(matches!(src.open_dir(name), Err(OpenProblem::NonRegular)));
        assert!(matches!(src.open_file(name), Err(OpenProblem::NonRegular)));
        assert!(src.kind(name).unwrap() == Kind::Other);
    }

    #[test]
    fn a_name_that_is_not_one_plain_component_is_refused() {
        let root = mora_test_support::Scratch::in_temp("windows-plain-names");
        fs::write(root.join("a.mr"), "return 0;").unwrap();
        fs::create_dir(root.join("inner")).unwrap();
        let dir = Directory::root(&root).unwrap();
        for name in [
            "..",
            ".",
            "",
            "inner\\..",
            "inner/..",
            "a.mr:stream",
            "C:a.mr",
        ] {
            let name = OsStr::new(name);
            assert!(dir.open_dir(name).is_err(), "{name:?}");
            assert!(dir.open_file(name).is_err(), "{name:?}");
            assert!(dir.kind(name).is_err(), "{name:?}");
        }
    }

    #[test]
    fn a_folder_lists_its_names_without_dot_entries() {
        let root = mora_test_support::Scratch::in_temp("windows-entries");
        fs::write(root.join("a.mr"), "return 0;").unwrap();
        fs::create_dir(root.join("inner")).unwrap();
        let mut names: Vec<_> = Directory::root(&root)
            .unwrap()
            .entries()
            .unwrap()
            .map(|name| name.unwrap())
            .collect();
        names.sort();
        assert_eq!(names, ["a.mr", "inner"]);
    }
}
