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
    FILE_CREATE, FILE_DIRECTORY_FILE, FILE_DISPOSITION_DELETE,
    FILE_DISPOSITION_IGNORE_READONLY_ATTRIBUTE, FILE_DISPOSITION_INFORMATION,
    FILE_DISPOSITION_INFORMATION_EX, FILE_DISPOSITION_POSIX_SEMANTICS, FILE_NAMES_INFORMATION,
    FILE_NON_DIRECTORY_FILE, FILE_OPEN, FILE_OPEN_FOR_BACKUP_INTENT, FILE_OPEN_IF,
    FILE_OPEN_REPARSE_POINT, FILE_SYNCHRONOUS_IO_NONALERT, FileDispositionInformation,
    FileDispositionInformationEx, FileNamesInformation, NtCreateFile, NtQueryDirectoryFile,
    NtSetInformationFile,
};
use windows_sys::Win32::Foundation::{
    ERROR_DELETE_PENDING, HANDLE, NTSTATUS, OBJ_CASE_INSENSITIVE, RtlNtStatusToDosError,
    STATUS_DELETE_PENDING, STATUS_FILE_IS_A_DIRECTORY, STATUS_INVALID_DEVICE_REQUEST,
    STATUS_INVALID_INFO_CLASS, STATUS_INVALID_PARAMETER, STATUS_NO_MORE_FILES, STATUS_NO_SUCH_FILE,
    STATUS_NOT_A_DIRECTORY, STATUS_NOT_IMPLEMENTED, STATUS_NOT_SUPPORTED, UNICODE_STRING,
};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, DELETE, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_ID_INFO, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE,
    FILE_SHARE_READ, FILE_SHARE_WRITE, FileIdInfo, GetFileInformationByHandle,
    GetFileInformationByHandleEx, SYNCHRONIZE,
};
use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;

use super::{Kind, OpenProblem, replaced};

/// How a held folder and the lock files are shared: others may read and write,
/// but not delete or rename them while they are open.
const SHARE_READ_WRITE: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE;
/// How a handle that deletes on close is shared, so that it can delete what
/// the clean-up's own handles have open.
const SHARE_ALL: u32 = SHARE_READ_WRITE | FILE_SHARE_DELETE;

/// A project folder held open. Every child is opened relative to this handle,
/// never by a path, so a folder swapped for a junction after it was accepted
/// cannot redirect the search elsewhere (§17.3).
#[derive(Debug)]
pub(crate) struct Directory {
    held: Arc<Held>,
}

#[derive(Debug)]
struct Held {
    file: File,
    _parent: Option<Arc<Self>>,
}

impl Directory {
    /// Opens the project folder by its path, following links and junctions in it
    /// and above it (§17.3).
    pub(crate) fn root(path: &Path) -> Result<Self, OpenProblem> {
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

    pub(crate) fn open_dir(&self, name: &OsStr) -> Result<Self, OpenProblem> {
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

    /// Opens the folder `name` like [`Directory::open_dir`]: Windows has no
    /// handle that only passes through a folder, so a folder that cannot be
    /// read cannot be opened here either.
    pub(crate) fn open_dir_to_pass_through(&self, name: &OsStr) -> Result<Self, OpenProblem> {
        self.open_dir(name)
    }

    /// Makes the folder `name`, which must not exist, and returns it open:
    /// the handle the create gives, so it is the folder this call made.
    pub(crate) fn create_dir(&self, name: &OsStr) -> io::Result<Self> {
        let file = self.open_child_as(
            name,
            FILE_GENERIC_READ,
            SHARE_READ_WRITE,
            FILE_CREATE,
            FILE_DIRECTORY_FILE,
        )?;
        Ok(Self {
            held: Arc::new(Held {
                file,
                _parent: Some(Arc::clone(&self.held)),
            }),
        })
    }

    /// Opens the lock file `name` of this folder for reading and writing,
    /// made when `create` says so, and never through a link.
    pub(crate) fn open_lock(&self, name: &OsStr, create: bool) -> io::Result<File> {
        let file = self
            .open_child_as(
                name,
                FILE_GENERIC_READ | FILE_GENERIC_WRITE,
                SHARE_READ_WRITE,
                if create { FILE_OPEN_IF } else { FILE_OPEN },
                FILE_NON_DIRECTORY_FILE,
            )
            .map_err(io::Error::from)?;
        if !regular(&file.metadata()?) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected a regular lock file",
            ));
        }
        Ok(file)
    }

    /// Removes the entry `name`, which is not a folder, itself: a link or
    /// junction is removed, never what it points at.
    pub(super) fn remove_entry(&self, name: &OsStr) -> io::Result<()> {
        self.delete(name, 0)
    }

    /// Removes the empty folder `name` if it is still the folder `id`, checked
    /// on the very handle that deletes it.
    pub(super) fn remove_empty_dir_if(&self, name: &OsStr, id: EntryId) -> io::Result<()> {
        self.delete_if(name, FILE_DIRECTORY_FILE, Some(id))
    }

    /// The identity of this folder.
    pub(crate) fn id(&self) -> io::Result<EntryId> {
        identity(&self.held.file)
    }

    /// Deletes the child `name`, itself and never what a link there points at.
    /// As the standard library does, it asks for a POSIX delete, which takes
    /// the name away when this handle closes even while another handle that
    /// shares delete (a virus scan of a fresh file) holds it open, and which
    /// ignores the read-only attribute. Where the file system does not
    /// support that (FAT, older systems), it falls back to the classic delete,
    /// which waits for the last handle to close and refuses a read-only file;
    /// a folder whose child is still open elsewhere is then left in place for
    /// the next clean-up. A child something else is already deleting counts
    /// as deleted.
    fn delete(&self, name: &OsStr, options: u32) -> io::Result<()> {
        self.delete_if(name, options, None)
    }

    /// [`Directory::delete`], refusing a child that is not the object `id`
    /// when one is given.
    fn delete_if(&self, name: &OsStr, options: u32, id: Option<EntryId>) -> io::Result<()> {
        let opened = self.open_child_as(
            name,
            DELETE | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
            SHARE_ALL,
            FILE_OPEN,
            options,
        );
        let file = match opened {
            Ok(file) => file,
            Err(OpenProblem::Io(error)) if is_delete_pending(&error) => return Ok(()),
            Err(problem) => return Err(problem.into()),
        };
        if let Some(id) = id
            && identity(&file)? != id
        {
            return Err(replaced());
        }
        delete_on_close(&file)?;
        // The delete happens as this handle closes.
        drop(file);
        Ok(())
    }

    pub(crate) fn open_file(&self, name: &OsStr) -> Result<(File, Metadata), OpenProblem> {
        let file = self.open_child(name, FILE_GENERIC_READ, FILE_NON_DIRECTORY_FILE)?;
        let metadata = file.metadata()?;
        if !regular(&metadata) {
            return Err(OpenProblem::NonRegular);
        }
        Ok((file, metadata))
    }

    pub(crate) fn kind(&self, name: &OsStr) -> io::Result<Kind> {
        let file = self
            .open_child(name, FILE_READ_ATTRIBUTES | SYNCHRONIZE, 0)
            .map_err(|problem| match problem {
                OpenProblem::Io(error) => error,
                OpenProblem::NonRegular => io::ErrorKind::InvalidData.into(),
            })?;
        Ok(kind(&file.metadata()?))
    }

    pub(crate) fn entries(&self) -> io::Result<Entries> {
        let mut entries = Entries {
            held: Arc::clone(&self.held),
            buffer: vec![0; BUFFER_WORDS],
            filled: 0,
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
        self.open_child_as(name, access, SHARE_READ_WRITE, FILE_OPEN, options)
    }

    /// Opens or makes the child `name` as [`Directory::open_child`] does, with
    /// the sharing and the disposition (`FILE_OPEN`, `FILE_CREATE`...) given.
    fn open_child_as(
        &self,
        name: &OsStr,
        access: u32,
        share: u32,
        disposition: u32,
        options: u32,
    ) -> Result<File, OpenProblem> {
        let (wide, length) = plain_name(name)?;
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
                share,
                disposition,
                options
                    | FILE_OPEN_REPARSE_POINT
                    | FILE_SYNCHRONOUS_IO_NONALERT
                    | FILE_OPEN_FOR_BACKUP_INTENT,
                null(),
                0,
            )
        };
        if status < 0 {
            return Err(open_problem(status));
        }
        // SAFETY: the call succeeded, so `handle` is a new handle that nothing
        // else owns.
        Ok(File::from(unsafe { OwnedHandle::from_raw_handle(handle) }))
    }
}

/// A single leaf name and its length in bytes for a folder-relative operation.
fn plain_name(name: &OsStr) -> io::Result<(Vec<u16>, u16)> {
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
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a single file name",
        ));
    };
    Ok((wide, length))
}

/// Whether the file system or the system lacks the extended operation.
fn ex_form_unsupported(status: NTSTATUS) -> bool {
    matches!(
        status,
        STATUS_INVALID_PARAMETER
            | STATUS_NOT_SUPPORTED
            | STATUS_INVALID_DEVICE_REQUEST
            | STATUS_NOT_IMPLEMENTED
            | STATUS_INVALID_INFO_CLASS
    )
}

/// Why opening a child failed with `status`.
fn open_problem(status: NTSTATUS) -> OpenProblem {
    match status {
        STATUS_NOT_A_DIRECTORY | STATUS_FILE_IS_A_DIRECTORY => OpenProblem::NonRegular,
        status => status_io_error(status).into(),
    }
}

/// Preserve a pending delete on open and rename. The system's conversion
/// would report it as access denied.
fn status_io_error(status: NTSTATUS) -> io::Error {
    match status {
        STATUS_DELETE_PENDING => io::Error::from_raw_os_error(ERROR_DELETE_PENDING as i32),
        status => status_error(status),
    }
}

/// What tells one file or folder from another: its volume's serial number
/// and its file id there, 128 bits wide as ReFS keeps it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct EntryId {
    volume: u64,
    index: u128,
}

/// Whether `error` says the entry is gone: missing, or (Windows) being deleted.
/// Permission errors and links are not gone.
pub(in crate::fs) fn is_gone(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::NotFound || is_delete_pending(error)
}

fn is_delete_pending(error: &io::Error) -> bool {
    error.raw_os_error() == Some(ERROR_DELETE_PENDING as i32)
}

/// The identity of the open `file`: its 128-bit file id where the system
/// gives one (`FileIdInfo`), else the 64-bit file index, which ReFS may not
/// keep unique.
fn identity(file: &File) -> io::Result<EntryId> {
    let handle = file.as_raw_handle();
    let mut wide = FILE_ID_INFO::default();
    // SAFETY: `wide` is a live local of the structure `FileIdInfo` names,
    // with its size passed, and the handle stays open through `file`.
    let given = unsafe {
        GetFileInformationByHandleEx(
            handle,
            FileIdInfo,
            (&raw mut wide).cast(),
            size_of_val(&wide) as u32,
        )
    };
    if given != 0 {
        return Ok(EntryId {
            volume: wide.VolumeSerialNumber,
            index: u128::from_le_bytes(wide.FileId.Identifier),
        });
    }
    let info = file_information(file)?;
    Ok(EntryId {
        volume: u64::from(info.dwVolumeSerialNumber),
        index: (u128::from(info.nFileIndexHigh) << 32) | u128::from(info.nFileIndexLow),
    })
}

fn file_information(file: &File) -> io::Result<BY_HANDLE_FILE_INFORMATION> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: `info` is a live local the call fills, and the handle stays
    // open through `file`.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &raw mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(info)
}

fn delete_on_close(file: &File) -> io::Result<()> {
    let status = match set_disposition(file, true) {
        status if ex_form_unsupported(status) => set_disposition(file, false),
        status => status,
    };
    if status < 0 {
        return Err(status_error(status));
    }
    Ok(())
}

/// Marks the open `file` for deletion: a POSIX delete that ignores the
/// read-only attribute when `posix` holds, else the classic one. Returns the
/// call's status.
fn set_disposition(file: &File, posix: bool) -> NTSTATUS {
    let mut block = IO_STATUS_BLOCK::default();
    let handle = file.as_raw_handle();
    if posix {
        let info = FILE_DISPOSITION_INFORMATION_EX {
            Flags: FILE_DISPOSITION_DELETE
                | FILE_DISPOSITION_POSIX_SEMANTICS
                | FILE_DISPOSITION_IGNORE_READONLY_ATTRIBUTE,
        };
        // SAFETY: `info` is the structure `FileDispositionInformationEx`
        // names, live for the call, with its size passed; `handle` stays open
        // through `file`, and `block` is a live local.
        unsafe {
            NtSetInformationFile(
                handle,
                &raw mut block,
                (&raw const info).cast(),
                size_of_val(&info) as u32,
                FileDispositionInformationEx,
            )
        }
    } else {
        let info = FILE_DISPOSITION_INFORMATION {
            DeleteFile: u8::from(true),
        };
        // SAFETY: `info` is the structure `FileDispositionInformation` names,
        // live for the call, with its size passed; `handle` stays open
        // through `file`, and `block` is a live local.
        unsafe {
            NtSetInformationFile(
                handle,
                &raw mut block,
                (&raw const info).cast(),
                size_of_val(&info) as u32,
                FileDispositionInformation,
            )
        }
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

pub(crate) fn real_directory(metadata: &Metadata) -> bool {
    kind(metadata) == Kind::Directory
}

pub(crate) fn regular(metadata: &Metadata) -> bool {
    kind(metadata) == Kind::Regular
}

/// The size of the buffer a directory read fills, in `u64`s so that every
/// record in it is aligned.
const BUFFER_WORDS: usize = 2048;

/// The names in a folder, read through the folder's own handle.
pub(crate) struct Entries {
    /// The folder whose handle keeps the enumeration open.
    held: Arc<Held>,
    /// Aligned storage for a batch of directory records.
    buffer: Vec<u64>,
    /// How many bytes of `buffer` the last read filled.
    filled: usize,
    /// The byte offset of the next record in `buffer`.
    offset: usize,
    /// Whether `buffer` still holds records.
    pending: bool,
    /// Whether the next read starts at the beginning of the folder.
    restart: bool,
    /// Whether the iterator reached the end or stopped on an error.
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
                u8::from(false),
                null(),
                u8::from(self.restart),
            )
        };
        self.restart = false;
        match status {
            STATUS_NO_MORE_FILES | STATUS_NO_SUCH_FILE => Ok(false),
            status if status < 0 => Err(status_error(status)),
            // A read that filled nothing has no record to walk.
            _ if block.Information == 0 => Ok(false),
            _ => {
                self.filled = block.Information;
                self.offset = 0;
                self.pending = true;
                Ok(true)
            }
        }
    }
}

/// The `FILE_NAMES_INFORMATION` record at byte `offset` of the first `filled`
/// bytes of `buffer`: the offset from it of the next record, 0 for the last,
/// and its name. The record is checked to lie inside those bytes, on a record
/// boundary, before any of it is read, so a short or malformed read is an
/// error and never a read past what the system wrote.
fn record_at(buffer: &[u64], filled: usize, offset: usize) -> io::Result<(usize, &[u16])> {
    const HEADER: usize = std::mem::offset_of!(FILE_NAMES_INFORMATION, FileName);
    let malformed = || io::Error::new(io::ErrorKind::InvalidData, "malformed directory record");
    let filled = filled.min(std::mem::size_of_val(buffer));
    let aligned = offset.is_multiple_of(align_of::<FILE_NAMES_INFORMATION>());
    if !aligned || offset.checked_add(HEADER).is_none_or(|end| end > filled) {
        return Err(malformed());
    }
    let base = buffer.as_ptr().cast::<u8>();
    // SAFETY: the header's bytes lie inside `buffer` and `offset` is aligned
    // for the record, as checked above; `buffer` is initialized.
    let (next, bytes) = unsafe {
        let record = base.add(offset).cast::<FILE_NAMES_INFORMATION>();
        (
            (*record).NextEntryOffset as usize,
            (*record).FileNameLength as usize,
        )
    };
    let name = offset + HEADER;
    if !bytes.is_multiple_of(2) || name.checked_add(bytes).is_none_or(|end| end > filled) {
        return Err(malformed());
    }
    // SAFETY: the name's bytes lie inside `buffer`, as checked above, and
    // start 2-aligned, since the record is 4-aligned and its header 12 bytes.
    let units = unsafe { std::slice::from_raw_parts(base.add(name).cast::<u16>(), bytes / 2) };
    Ok((next, units))
}

impl Iterator for Entries {
    type Item = io::Result<OsString>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if self.pending {
                let (next, name) = match record_at(&self.buffer, self.filled, self.offset) {
                    Ok((next, units)) => (next, OsString::from_wide(units)),
                    Err(error) => {
                        self.pending = false;
                        self.done = true;
                        return Some(Err(error));
                    }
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
pub(super) fn hold_for_delete(path: &Path) -> File {
    let held = OpenOptions::new()
        .access_mode(DELETE)
        .share_mode(SHARE_ALL)
        .open(path)
        .unwrap();
    assert!(set_disposition(&held, false) >= 0);
    held
}

#[cfg(test)]
pub(super) fn editor_save(from: &Path, to: &Path) {
    use windows_sys::Win32::Storage::FileSystem::ReplaceFileW;

    let wide = |path: &Path| {
        path.as_os_str()
            .encode_wide()
            .chain([0])
            .collect::<Vec<_>>()
    };
    let from = wide(from);
    let to = wide(to);
    // SAFETY: Both paths are terminated and live through the call.
    let ok = unsafe { ReplaceFileW(to.as_ptr(), from.as_ptr(), null(), 0, null(), null()) };
    assert_ne!(ok, 0, "{}", io::Error::last_os_error());
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    use mora_test_support::junction;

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
    fn an_open_refused_for_a_pending_delete_says_so() {
        let OpenProblem::Io(error) = open_problem(STATUS_DELETE_PENDING) else {
            panic!("a pending delete is an I/O error");
        };
        assert_eq!(error.raw_os_error(), Some(ERROR_DELETE_PENDING as i32));
    }

    #[test]
    fn a_classic_delete_removes_the_file_when_the_last_handle_closes() {
        let root = mora_test_support::Scratch::in_temp("windows-classic-delete");
        let path = root.join("file");
        fs::write(&path, "x").unwrap();
        let file = hold_for_delete(&path);
        drop(file);
        assert!(!path.exists());
    }

    #[test]
    fn a_child_whose_delete_is_already_pending_counts_as_deleted() {
        let root = mora_test_support::Scratch::in_temp("windows-delete-pending");
        fs::create_dir(root.join("tree")).unwrap();
        let path = root.join("tree/file");
        fs::write(&path, "x").unwrap();
        // Another handle marks the file for a classic delete and stays open,
        // so the file is still there and a new open of it is refused.
        let pending = hold_for_delete(&path);
        let tree = Directory::root(&root)
            .unwrap()
            .open_dir("tree".as_ref())
            .unwrap();
        tree.remove_entry("file".as_ref()).unwrap();
        drop(pending);
        assert!(!path.exists());
    }

    #[test]
    fn only_unsupported_extended_operations_allow_the_classic_delete() {
        use windows_sys::Win32::Foundation::{STATUS_ACCESS_DENIED, STATUS_SHARING_VIOLATION};

        for status in [
            STATUS_INVALID_PARAMETER,
            STATUS_NOT_SUPPORTED,
            STATUS_INVALID_DEVICE_REQUEST,
            STATUS_NOT_IMPLEMENTED,
            STATUS_INVALID_INFO_CLASS,
        ] {
            assert!(ex_form_unsupported(status), "{status:#x}");
        }
        for status in [0, STATUS_ACCESS_DENIED, STATUS_SHARING_VIOLATION] {
            assert!(!ex_form_unsupported(status), "{status:#x}");
        }
    }

    #[test]
    fn a_rename_request_names_one_leaf_under_the_held_folder() {
        use std::mem::offset_of;

        use windows_sys::Wdk::Storage::FileSystem::{
            FILE_RENAME_INFORMATION, FILE_RENAME_POSIX_SEMANTICS, FILE_RENAME_REPLACE_IF_EXISTS,
        };

        let root = mora_test_support::Scratch::in_temp("windows-rename-request");
        let dir = Directory::root(&root).unwrap();
        for name in ["a", "𝄞é.mr", "source-name.mr"] {
            let wide: Vec<u16> = name.encode_utf16().collect();
            let bytes = size_of_val(wide.as_slice());
            let (buffer, length) = dir.rename_request(name.as_ref()).unwrap();
            assert_eq!(
                length as usize,
                size_of::<FILE_RENAME_INFORMATION>() + bytes
            );
            assert_eq!(buffer.len(), (length as usize).div_ceil(size_of::<u64>()));
            let start = offset_of!(FILE_RENAME_INFORMATION, FileName);
            assert!(start + bytes <= length as usize);
            let base = buffer.as_ptr().cast::<u8>();
            // SAFETY: The u64 buffer aligns the header, and the checks above
            // bound both the header and the UTF-16 name inside the buffer.
            unsafe {
                let info = &*base.cast::<FILE_RENAME_INFORMATION>();
                assert_eq!(info.RootDirectory, dir.held.file.as_raw_handle());
                assert_eq!(info.FileNameLength as usize, bytes);
                assert_eq!(
                    info.Anonymous.Flags,
                    FILE_RENAME_REPLACE_IF_EXISTS | FILE_RENAME_POSIX_SEMANTICS
                );
                let leaf = std::slice::from_raw_parts(base.add(start).cast::<u16>(), wide.len());
                assert_eq!(leaf, wide);
            }
        }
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
            "a\0.mr",
            &"x".repeat(32_768),
        ] {
            let name = OsStr::new(name);
            assert!(dir.open_dir(name).is_err(), "{name:?}");
            assert!(dir.open_file(name).is_err(), "{name:?}");
            assert!(dir.kind(name).is_err(), "{name:?}");
            assert_eq!(
                dir.rename_request(name).unwrap_err().kind(),
                io::ErrorKind::InvalidInput,
                "{name:?}"
            );
        }
    }

    /// A buffer of `FILE_NAMES_INFORMATION` records: each given as its
    /// next-record offset, its name length in bytes and its name, placed at
    /// the given byte offsets.
    fn records(entries: &[(usize, u32, u32, &str)]) -> Vec<u64> {
        let mut bytes = vec![0u8; BUFFER_WORDS * size_of::<u64>()];
        for &(at, next, length, name) in entries {
            bytes[at..at + 4].copy_from_slice(&next.to_le_bytes());
            bytes[at + 8..at + 12].copy_from_slice(&length.to_le_bytes());
            for (index, unit) in name.encode_utf16().enumerate() {
                let start = at + 12 + index * 2;
                bytes[start..start + 2].copy_from_slice(&unit.to_le_bytes());
            }
        }
        let (words, []) = bytes.as_chunks::<8>() else {
            unreachable!("the buffer is a whole number of words");
        };
        words.iter().map(|word| u64::from_le_bytes(*word)).collect()
    }

    #[test]
    fn a_record_inside_the_filled_bytes_is_read() {
        let buffer = records(&[(0, 24, 4, "ab"), (24, 0, 2, "c")]);
        let (next, name) = record_at(&buffer, 38, 0).unwrap();
        assert_eq!(
            (next, String::from_utf16(name).unwrap()),
            (24, "ab".to_owned())
        );
        let (next, name) = record_at(&buffer, 38, 24).unwrap();
        assert_eq!(
            (next, String::from_utf16(name).unwrap()),
            (0, "c".to_owned())
        );
    }

    #[test]
    fn a_record_outside_the_filled_bytes_or_misaligned_is_malformed() {
        let buffer = records(&[(0, 0, 4, "ab")]);
        for (filled, offset) in [
            // The header is cut short.
            (11, 0),
            // The name runs past the filled bytes.
            (15, 0),
            // Nothing was filled.
            (0, 0),
            // Not on a record boundary.
            (16, 2),
            // Past the buffer itself.
            (usize::MAX, BUFFER_WORDS * size_of::<u64>()),
        ] {
            let error = record_at(&buffer, filled, offset).unwrap_err();
            assert_eq!(
                error.kind(),
                io::ErrorKind::InvalidData,
                "{filled} {offset}"
            );
        }
        let odd = records(&[(0, 0, 3, "ab")]);
        assert!(record_at(&odd, 16, 0).is_err());
        let huge = records(&[(0, 0, u32::MAX, "")]);
        assert!(record_at(&huge, usize::MAX, 0).is_err());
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

pub(super) fn opened_id(file: &File, _: &Metadata) -> io::Result<EntryId> {
    identity(file)
}

pub(super) use replace::{KeptMode, TempFile, check_replace_rules};

mod replace {
    use std::mem::offset_of;
    use std::os::windows::io::AsRawHandle;

    use windows_sys::Wdk::Storage::FileSystem::{
        FILE_RENAME_INFORMATION, FILE_RENAME_POSIX_SEMANTICS, FILE_RENAME_REPLACE_IF_EXISTS,
        FileRenameInformationEx,
    };
    use windows_sys::Win32::Foundation::{ERROR_SHARING_VIOLATION, STATUS_SHARING_VIOLATION};
    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_READONLY;

    use super::{
        DELETE, Directory, EntryId, FILE_CREATE, FILE_GENERIC_READ, FILE_GENERIC_WRITE,
        FILE_NON_DIRECTORY_FILE, FILE_OPEN, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE,
        FILE_SHARE_READ, File, IO_STATUS_BLOCK, NtSetInformationFile, OpenProblem, OsStr, OsString,
        SHARE_ALL, SYNCHRONIZE, delete_on_close, ex_form_unsupported, file_information, identity,
        io, plain_name, regular, status_io_error,
    };
    use crate::fs::ReplaceProblem;

    // Keep writers out while allowing a POSIX rename over the open source.
    const SHARE_READ_DELETE: u32 = FILE_SHARE_READ | FILE_SHARE_DELETE;

    #[derive(PartialEq, Eq)]
    pub(in crate::fs) struct KeptMode;

    pub(in crate::fs) fn check_replace_rules(source: &File) -> Result<KeptMode, ReplaceProblem> {
        let info = file_information(source)?;
        if info.dwFileAttributes & FILE_ATTRIBUTE_READONLY != 0 {
            return Err(ReplaceProblem::ReadOnly);
        }
        if info.nNumberOfLinks != 1 {
            return Err(ReplaceProblem::Linked);
        }
        Ok(KeptMode)
    }

    impl Directory {
        pub(in crate::fs) fn open_to_replace(
            &self,
            name: &OsStr,
        ) -> Result<(File, EntryId), ReplaceProblem> {
            let file = self
                .open_child_as(
                    name,
                    FILE_GENERIC_READ | DELETE,
                    SHARE_READ_DELETE,
                    FILE_OPEN,
                    FILE_NON_DIRECTORY_FILE,
                )
                .map_err(|problem| match problem {
                    OpenProblem::Io(error)
                        if error.raw_os_error() == Some(ERROR_SHARING_VIOLATION as i32) =>
                    {
                        ReplaceProblem::Busy
                    }
                    other => other.into(),
                })?;
            if !regular(&file.metadata()?) {
                return Err(ReplaceProblem::NonRegular);
            }
            let id = identity(&file)?;
            Ok((file, id))
        }

        pub(in crate::fs) fn child_id(&self, name: &OsStr) -> Result<EntryId, ReplaceProblem> {
            let file = self.open_child_as(
                name,
                FILE_READ_ATTRIBUTES | SYNCHRONIZE,
                SHARE_ALL,
                FILE_OPEN,
                0,
            )?;
            Ok(identity(&file)?)
        }

        pub(in crate::fs) fn make_file(&self, name: &OsStr) -> io::Result<File> {
            self.open_child_as(
                name,
                FILE_GENERIC_WRITE | DELETE,
                SHARE_READ_DELETE,
                FILE_CREATE,
                FILE_NON_DIRECTORY_FILE,
            )
            .map_err(io::Error::from)
        }

        pub(super) fn rename_request(&self, name: &OsStr) -> io::Result<(Vec<u64>, u32)> {
            let (wide, bytes) = plain_name(name)?;
            let length = size_of::<FILE_RENAME_INFORMATION>() + usize::from(bytes);
            let mut buffer = vec![0u64; length.div_ceil(size_of::<u64>())];
            let base = buffer.as_mut_ptr().cast::<u8>();
            let info = base.cast::<FILE_RENAME_INFORMATION>();
            // SAFETY: The u64 buffer aligns the header and holds the entire name
            // starting at FileName. The folder stays open through the rename.
            unsafe {
                (*info).Anonymous.Flags =
                    FILE_RENAME_REPLACE_IF_EXISTS | FILE_RENAME_POSIX_SEMANTICS;
                (*info).RootDirectory = self.held.file.as_raw_handle();
                (*info).FileNameLength = u32::from(bytes);
                base.add(offset_of!(FILE_RENAME_INFORMATION, FileName))
                    .cast::<u16>()
                    .copy_from_nonoverlapping(wide.as_ptr(), wide.len());
            }
            Ok((buffer, length as u32))
        }

        pub(in crate::fs) fn rename_temp_over(
            &self,
            mut temp: TempFile,
            name: &OsStr,
        ) -> Result<(), ReplaceProblem> {
            if self.child_id(&temp.name)? != identity(&temp.file)? {
                return Err(ReplaceProblem::Changed);
            }
            let (buffer, length) = self.rename_request(name)?;
            let mut block = IO_STATUS_BLOCK::default();
            // SAFETY: The request holds the header and leaf for FileRenameInformationEx.
            // Both handles, the buffer and the status block live through this call.
            let status = unsafe {
                NtSetInformationFile(
                    temp.file.as_raw_handle(),
                    &raw mut block,
                    buffer.as_ptr().cast(),
                    length,
                    FileRenameInformationEx,
                )
            };
            if status == STATUS_SHARING_VIOLATION {
                return Err(ReplaceProblem::Busy);
            }
            if ex_form_unsupported(status) {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "this file system cannot replace a file that is open",
                )
                .into());
            }
            if status < 0 {
                return Err(status_io_error(status).into());
            }
            temp.armed = false;
            Ok(())
        }
    }

    pub(in crate::fs) struct TempFile {
        pub(in crate::fs) name: OsString,
        pub(in crate::fs) file: File,
        armed: bool,
    }

    impl TempFile {
        pub(in crate::fs) fn new(_: &Directory, name: OsString, file: File) -> Self {
            Self {
                name,
                file,
                armed: true,
            }
        }

        pub(in crate::fs) fn finish(&self, _: &KeptMode) -> io::Result<()> {
            Ok(())
        }
    }

    impl Drop for TempFile {
        fn drop(&mut self) {
            if self.armed {
                let _ = delete_on_close(&self.file);
            }
        }
    }
}
