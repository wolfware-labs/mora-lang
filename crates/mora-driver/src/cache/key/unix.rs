//! Trust checks on the open directories and files of the Unix key store.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::fs::{File, Metadata};
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path};

use nix::unistd::{Gid, Group, User, getegid, geteuid};

use crate::fs::Directory;

use super::untrusted;

/// Links followed on the way to the base, so a loop ends.
const MAX_LINKS: usize = 16;

/// The nearest folder of `base` that exists, reached by a walk that trusts
/// it, and the names below it still to make, in order: an absolute
/// `XDG_CACHE_HOME` need not exist yet.
pub(super) type Base = (Directory, Vec<OsString>);

pub(super) fn trusted_base(base: &Path, project: &Directory) -> io::Result<Base> {
    trusted_base_with(base, project, |owner| owner == 0)
}

/// Walks to the user's cache base without following links, except a link
/// that `trusted_owner` accepts and that sits in a folder neither the group
/// nor others can write (`/home -> var/home`). The base itself is never a
/// link, so everything from the user's own folders down is not followed.
pub(super) fn trusted_base_with(
    base: &Path,
    project: &Directory,
    trusted_owner: impl Fn(u32) -> bool,
) -> io::Result<Base> {
    trusted_base_for(
        base,
        project,
        geteuid().as_raw(),
        trusted_owner,
        MetadataExt::uid,
    )
}

/// [`trusted_base_with`] for the folders of `user`, with `folder_owner`
/// reading who owns a folder on the way, so a test can walk as someone who
/// owns none of them, or make one folder read as a third account's.
pub(super) fn trusted_base_for(
    base: &Path,
    project: &Directory,
    user: u32,
    trusted_owner: impl Fn(u32) -> bool,
    folder_owner: impl Fn(&Metadata) -> u32,
) -> io::Result<Base> {
    if !base.is_absolute() {
        return Err(untrusted());
    }
    let mut current = Directory::cache_root(Path::new("/"))?;
    if same_directory(&current, project)? {
        return Err(untrusted());
    }
    let mut pending: VecDeque<OsString> = VecDeque::new();
    for part in base.components() {
        match part {
            Component::RootDir => {}
            Component::Normal(name) => pending.push_back(name.to_owned()),
            _ => return Err(untrusted()),
        }
    }
    let mut links = 0;
    let mut missing = Vec::new();
    while let Some(name) = pending.pop_front() {
        let parent = current.handle().metadata()?;
        // Only the user or root may own a folder on the way, whether it holds
        // the next folder or a link to it: anyone else could put another
        // entry in its place.
        let parent_owner = folder_owner(&parent);
        if !(parent_owner == user || parent_owner == 0) {
            return Err(untrusted());
        }
        let link = match current.link(&name) {
            // The rest is made below the nearest folder that exists, which
            // must then be the user's (below).
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                missing.push(name);
                missing.extend(pending.drain(..));
                break;
            }
            other => other?,
        };
        if let Some((owner, target)) = link {
            links += 1;
            if pending.is_empty()
                || links > MAX_LINKS
                || !trusted_owner(owner)
                || parent.mode() & 0o022 != 0
            {
                return Err(untrusted());
            }
            let mut parts = VecDeque::new();
            for part in target.components() {
                match part {
                    Component::RootDir if parts.is_empty() => {
                        current = Directory::cache_root(Path::new("/"))?;
                    }
                    Component::Normal(name) => parts.push_back(name.to_owned()),
                    Component::CurDir => {}
                    _ => return Err(untrusted()),
                }
            }
            parts.append(&mut pending);
            pending = parts;
            continue;
        }
        let child = current.open_dir(&name)?;
        let owner = folder_owner(&child.handle().metadata()?);
        // Others may not write a folder above the base unless it is sticky,
        // and nobody else may have the folder: the group may write, as for
        // a project's ancestors (D-164), but only the user or root owns what
        // it holds.
        let shared = parent.mode() & 0o022 != 0;
        if same_directory(&child, project)?
            || (shared && owner != user && owner != 0)
            || (parent.mode() & 0o002 != 0 && parent.mode() & 0o1000 == 0)
        {
            return Err(untrusted());
        }
        current = child;
    }
    check_user_folder(current.handle())?;
    Ok((current, missing))
}

pub(super) fn same_directory(first: &Directory, second: &Directory) -> io::Result<bool> {
    let first = first.handle().metadata()?;
    let second = second.handle().metadata()?;
    Ok((first.dev(), first.ino()) == (second.dev(), second.ino()))
}

/// `folder` is the user's and no other user may write it; the group may.
pub(super) fn check_user_folder(folder: &File) -> io::Result<()> {
    let metadata = folder.metadata()?;
    if metadata.uid() != geteuid().as_raw() || metadata.mode() & 0o002 != 0 {
        return Err(untrusted());
    }
    Ok(())
}

/// Only a group that `private_group` calls the user's own may write
/// `folder`, one of the folders from the base down to the one that holds
/// `mora/`, which passed [`check_user_folder`]; and a folder whose group
/// bits may be an ACL's mask, letting other users write it, is refused.
pub(super) fn check_group_write(
    folder: &File,
    private_group: impl Fn(u32) -> bool,
) -> io::Result<()> {
    let metadata = folder.metadata()?;
    if metadata.mode() & 0o020 != 0 && (!private_group(metadata.gid()) || has_access_acl(folder)?) {
        return Err(untrusted());
    }
    Ok(())
}

/// Whether `folder` has a POSIX access ACL, read through its handle. Its
/// entries for other users and groups show only as the group bits, which
/// then hold the ACL's mask.
#[cfg(target_os = "linux")]
fn has_access_acl(folder: &File) -> io::Result<bool> {
    access_acl_in(rustix::fs::fgetxattr_query(
        folder,
        c"system.posix_acl_access",
    ))
}

/// What the answer to the access ACL `query` says: only an absent attribute
/// (`ENODATA`) means no ACL. A file system that cannot hold the attribute
/// (`EOPNOTSUPP`, as NFSv4 with ACLs of its own) or fails to read it leaves
/// unknown who may write the folder, which refuses the key.
#[cfg(target_os = "linux")]
pub(super) fn access_acl_in(query: rustix::io::Result<usize>) -> io::Result<bool> {
    match query {
        Ok(_) => Ok(true),
        Err(rustix::io::Errno::NODATA) => Ok(false),
        Err(errno) => Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("the folder's ACLs cannot be checked ({errno})"),
        )),
    }
}

/// macOS keeps extended ACLs outside the mode bits and the attributes, so
/// they cannot be seen here (§14.15).
#[cfg(not(target_os = "linux"))]
fn has_access_acl(_folder: &File) -> io::Result<bool> {
    Ok(false)
}

/// Whether `gid` is the user's private group: the effective group, named
/// after the user, listing no member but the user. A group that lists no
/// member can still be the primary group of other users (`users`), which
/// its name tells apart; the password database itself is not searched for
/// other users with this primary group. A lookup that fails says no.
pub(super) fn is_private_group(gid: u32) -> bool {
    if gid != getegid().as_raw() {
        return false;
    }
    let group = Group::from_gid(Gid::from_raw(gid)).ok().flatten();
    let user = User::from_uid(geteuid()).ok().flatten();
    is_named_for(group.as_ref(), user.as_ref().map(|user| user.name.as_str()))
}

/// Whether `group` carries the name of `user` and lists no other member.
pub(super) fn is_named_for(group: Option<&Group>, user: Option<&str>) -> bool {
    let (Some(group), Some(user)) = (group, user) else {
        return false;
    };
    group.name == user && group.mem.iter().all(|member| member == user)
}

pub(super) fn check_private(file: &File, mode: u32) -> io::Result<()> {
    let metadata = file.metadata()?;
    if metadata.uid() != geteuid().as_raw() || metadata.mode() & 0o777 != mode {
        return Err(untrusted());
    }
    Ok(())
}
