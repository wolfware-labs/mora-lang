//! Trust checks on the open directories and files of the Unix key store.

use std::fs::File;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path};

use nix::unistd::geteuid;

use crate::fs::Directory;

use super::untrusted;

pub(super) fn trusted_base(base: &Path, project: &Directory) -> io::Result<Directory> {
    if !base.is_absolute() {
        return Err(untrusted());
    }
    let mut current = Directory::cache_root(Path::new("/"))?;
    let user = geteuid().as_raw();
    if same_directory(&current, project)? {
        return Err(untrusted());
    }
    for part in base.components() {
        let name = match part {
            Component::RootDir => continue,
            Component::Normal(name) => name,
            _ => return Err(untrusted()),
        };
        let parent = current.handle().metadata()?;
        let child = current.open_dir(name)?;
        let owner = child.handle().metadata()?.uid();
        if same_directory(&child, project)?
            || !(parent.uid() == user || parent.uid() == 0)
            || (parent.mode() & 0o022 != 0
                && (parent.mode() & 0o1000 == 0 || (owner != user && owner != 0)))
        {
            return Err(untrusted());
        }
        current = child;
    }
    let base = current.handle().metadata()?;
    if base.uid() != user || base.mode() & 0o022 != 0 {
        return Err(untrusted());
    }
    Ok(current)
}

pub(super) fn same_directory(first: &Directory, second: &Directory) -> io::Result<bool> {
    let first = first.handle().metadata()?;
    let second = second.handle().metadata()?;
    Ok((first.dev(), first.ino()) == (second.dev(), second.ino()))
}

pub(super) fn check_private(file: &File, mode: u32) -> io::Result<()> {
    let metadata = file.metadata()?;
    if metadata.uid() != geteuid().as_raw() || metadata.mode() & 0o777 != mode {
        return Err(untrusted());
    }
    Ok(())
}
