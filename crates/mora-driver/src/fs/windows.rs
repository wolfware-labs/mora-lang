//! Project directory handles on Windows, where reparse points include junctions.

use std::ffi::{OsStr, OsString};
use std::fs::{self, File, Metadata, OpenOptions, ReadDir};
use std::io;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_SHARE_READ, FILE_SHARE_WRITE,
};

use super::{Kind, OpenProblem};

pub(crate) struct Directory {
    path: PathBuf,
    held: Arc<Held>,
}

struct Held {
    _file: File,
    _parent: Option<Arc<Self>>,
}

impl Directory {
    pub(super) fn root(path: &Path) -> Result<Self, OpenProblem> {
        let path = std::path::absolute(path)?;
        let mut components = path.components();
        let Some(prefix @ Component::Prefix(_)) = components.next() else {
            return Err(
                io::Error::new(io::ErrorKind::InvalidInput, "expected an absolute path").into(),
            );
        };
        let Some(root @ Component::RootDir) = components.next() else {
            return Err(
                io::Error::new(io::ErrorKind::InvalidInput, "expected an absolute path").into(),
            );
        };
        let mut anchor = PathBuf::from(prefix.as_os_str());
        anchor.push(root.as_os_str());
        let mut dir = Self::at(anchor, None)?;
        for part in components {
            dir = dir.open_dir(part.as_os_str())?;
        }
        Ok(dir)
    }

    fn at(path: PathBuf, parent: Option<Arc<Held>>) -> Result<Self, OpenProblem> {
        if kind(&fs::symlink_metadata(&path)?) != Kind::Directory {
            return Err(OpenProblem::NonRegular);
        }
        let file = open(&path, FILE_FLAG_BACKUP_SEMANTICS)?;
        if kind(&file.metadata()?) != Kind::Directory {
            return Err(OpenProblem::NonRegular);
        }
        Ok(Self {
            path,
            held: Arc::new(Held {
                _file: file,
                _parent: parent,
            }),
        })
    }

    pub(super) fn open_dir(&self, name: &OsStr) -> Result<Self, OpenProblem> {
        Self::at(self.path.join(name), Some(Arc::clone(&self.held)))
    }

    pub(super) fn open_file(&self, name: &OsStr) -> Result<(File, Metadata), OpenProblem> {
        if self.kind(name)? != Kind::Regular {
            return Err(OpenProblem::NonRegular);
        }
        let file = open(&self.path.join(name), FILE_FLAG_BACKUP_SEMANTICS)?;
        let metadata = file.metadata()?;
        if !regular(&metadata) {
            return Err(OpenProblem::NonRegular);
        }
        Ok((file, metadata))
    }

    pub(super) fn kind(&self, name: &OsStr) -> io::Result<Kind> {
        Ok(kind(&fs::symlink_metadata(self.path.join(name))?))
    }

    pub(super) fn entries(&self) -> io::Result<Entries> {
        fs::read_dir(&self.path).map(Entries)
    }
}

fn open(path: &Path, flags: u32) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(flags | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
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

pub(super) struct Entries(ReadDir);

impl Iterator for Entries {
    type Item = io::Result<OsString>;

    fn next(&mut self) -> Option<Self::Item> {
        self.0
            .next()
            .map(|entry| entry.map(|entry| entry.file_name()))
    }
}
