//! Whether a folder of the user's may be written by another user (Unix): the
//! rule a group-writable folder is judged by (folder table rows 1 and 2, §17.11).

use std::fs::{File, Metadata};
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use nix::unistd::{Gid, Group, User, getegid, geteuid};

/// Whether the group of a folder with `metadata` may write it without letting
/// another user write it: it may not write it at all, or the group is the
/// user's private group (`private_group`) and the folder has no access ACL
/// (`access_acl`, asked only then). An ACL that cannot be read is an error.
pub(crate) fn group_write_is_private(
    metadata: &Metadata,
    private_group: impl Fn(u32) -> bool,
    access_acl: impl FnOnce() -> io::Result<bool>,
) -> io::Result<bool> {
    Ok(metadata.mode() & 0o020 == 0 || (private_group(metadata.gid()) && !access_acl()?))
}

/// Whether the folder at `folder`, reached through any links, has a POSIX
/// access ACL. Its entries for other users and groups show only as the group
/// bits, which then hold the ACL's mask.
#[cfg(target_os = "linux")]
pub(crate) fn has_access_acl_at(folder: &Path) -> io::Result<bool> {
    access_acl_in(rustix::fs::getxattr_query(
        folder,
        c"system.posix_acl_access",
    ))
}

/// Whether `folder`, an open folder, has a POSIX access ACL, read through its
/// handle: the folder cannot be swapped between the open and the read.
#[cfg(target_os = "linux")]
pub(crate) fn has_access_acl(folder: &File) -> io::Result<bool> {
    access_acl_in(rustix::fs::fgetxattr_query(
        folder,
        c"system.posix_acl_access",
    ))
}

/// What the answer to the access ACL `query` says: only an absent attribute
/// (`ENODATA`) means no ACL. A file system that cannot hold the attribute
/// (`EOPNOTSUPP`, as NFSv4 with ACLs of its own) or fails to read it leaves
/// unknown who may write the folder, which is an error.
#[cfg(target_os = "linux")]
pub(crate) fn access_acl_in(query: rustix::io::Result<usize>) -> io::Result<bool> {
    match query {
        Ok(_) => Ok(true),
        Err(rustix::io::Errno::NODATA) => Ok(false),
        Err(errno) => Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("the folder's ACLs cannot be checked ({errno})"),
        )),
    }
}

/// macOS keeps extended ACLs outside the mode bits and the attributes, and
/// they are not read here (folder table row 1, §17.11).
#[cfg(not(target_os = "linux"))]
pub(crate) fn has_access_acl_at(_folder: &Path) -> io::Result<bool> {
    Ok(false)
}

/// See the Linux version: macOS extended ACLs are not read (folder table row 2, §17.11).
#[cfg(not(target_os = "linux"))]
pub(crate) fn has_access_acl(_folder: &File) -> io::Result<bool> {
    Ok(false)
}

/// Whether `gid` is the user's private group: the effective group, named
/// after the user, listing no member but the user. A group that lists no
/// member can still be the primary group of other users (`users`), which
/// its name tells apart; the password database itself is not searched for
/// other users with this primary group. A lookup that fails says no.
pub(crate) fn is_private_group(gid: u32) -> bool {
    if gid != getegid().as_raw() {
        return false;
    }
    let group = Group::from_gid(Gid::from_raw(gid)).ok().flatten();
    let user = User::from_uid(geteuid()).ok().flatten();
    is_named_for(group.as_ref(), user.as_ref().map(|user| user.name.as_str()))
}

/// Whether `group` carries the name of `user` and lists no other member.
pub(crate) fn is_named_for(group: Option<&Group>, user: Option<&str>) -> bool {
    let (Some(group), Some(user)) = (group, user) else {
        return false;
    };
    group.name == user && group.mem.iter().all(|member| member == user)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Only a file system that says the attribute is absent shows that a folder
    /// has no access ACL: one that cannot hold the attribute (NFSv4 keeps its
    /// own ACLs) or fails to read it says nothing about who may write.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_folder_has_no_acl_only_when_the_attribute_is_absent() {
        use rustix::io::Errno;

        assert!(!access_acl_in(Err(Errno::NODATA)).unwrap());
        assert!(access_acl_in(Ok(44)).unwrap());
        for errno in [Errno::NOTSUP, Errno::ACCESS, Errno::IO] {
            let error = access_acl_in(Err(errno)).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::PermissionDenied, "{errno:?}");
            assert_eq!(
                error.to_string(),
                format!("the folder's ACLs cannot be checked ({errno})")
            );
        }
    }

    /// A POSIX access ACL that gives the user `uid` all rights, as the bytes
    /// of `system.posix_acl_access`: version 2, then each entry's tag, rights
    /// and id, in tag order.
    #[cfg(target_os = "linux")]
    pub(crate) fn acl_naming(uid: u32) -> Vec<u8> {
        const ANY: u32 = u32::MAX;
        let mut bytes = 2u32.to_le_bytes().to_vec();
        for (tag, rights, id) in [
            (0x01u16, 7u16, ANY), // the owner
            (0x02, 7, uid),       // the named user
            (0x04, 5, ANY),       // the owning group
            (0x10, 7, ANY),       // the mask
            (0x20, 5, ANY),       // others
        ] {
            bytes.extend(tag.to_le_bytes());
            bytes.extend(rights.to_le_bytes());
            bytes.extend(id.to_le_bytes());
        }
        bytes
    }

    /// A folder made here has no access ACL; one given an ACL has. A file
    /// system that refuses the ACL is then asked what it says of it: never
    /// that the folder has one.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_folder_has_an_access_acl_only_once_it_is_given_one() {
        let folder = mora_test_support::Scratch::in_temp("trust-acl");
        assert!(!has_access_acl_at(folder.path()).unwrap());
        let acl = acl_naming(geteuid().as_raw());
        match rustix::fs::setxattr(
            folder.path(),
            c"system.posix_acl_access",
            &acl,
            rustix::fs::XattrFlags::empty(),
        ) {
            Ok(()) => assert!(has_access_acl_at(folder.path()).unwrap()),
            Err(errno) => {
                assert_eq!(errno, rustix::io::Errno::NOTSUP, "the ACL was refused");
                assert!(!has_access_acl_at(folder.path()).unwrap_or(false));
            }
        }
    }

    /// The effective group is the user's private group exactly when the group
    /// database names it for the user and lists no one else.
    #[test]
    fn the_effective_group_is_private_as_the_group_database_says() {
        let effective = getegid();
        let group = Group::from_gid(effective).ok().flatten();
        let user = User::from_uid(geteuid()).ok().flatten();
        let expected = is_named_for(group.as_ref(), user.as_ref().map(|user| user.name.as_str()));
        assert_eq!(is_private_group(effective.as_raw()), expected);
    }

    #[test]
    fn only_the_effective_group_can_be_the_users_private_group() {
        let effective = getegid().as_raw();
        assert!(!is_private_group(effective.wrapping_add(1)));
    }

    #[test]
    fn a_group_is_the_users_own_only_when_named_for_the_user_alone() {
        let group = |name: &str, members: &[&str]| Group {
            name: name.to_owned(),
            passwd: std::ffi::CString::default(),
            gid: Gid::from_raw(1000),
            mem: members.iter().map(|&member| member.to_owned()).collect(),
        };
        assert!(is_named_for(Some(&group("ada", &[])), Some("ada")));
        assert!(is_named_for(Some(&group("ada", &["ada"])), Some("ada")));
        assert!(!is_named_for(
            Some(&group("ada", &["ada", "bob"])),
            Some("ada")
        ));
        assert!(!is_named_for(Some(&group("users", &[])), Some("ada")));
        assert!(!is_named_for(None, Some("ada")));
        assert!(!is_named_for(Some(&group("ada", &[])), None));
        // Whatever the group database says of the effective group, it is asked.
        let effective = getegid().as_raw();
        std::hint::black_box(is_private_group(effective));
    }

    #[test]
    fn group_write_is_private_only_for_the_users_own_group_without_acl() {
        let folder = mora_test_support::Scratch::in_temp("trust-group-write");
        let _mode = mora_test_support::ModeGuard::set(folder.path(), 0o775);
        let metadata = std::fs::metadata(folder.path()).unwrap();
        assert!(!group_write_is_private(&metadata, |_| false, || panic!("not asked")).unwrap());
        assert!(group_write_is_private(&metadata, |_| true, || Ok(false)).unwrap());
        assert!(!group_write_is_private(&metadata, |_| true, || Ok(true)).unwrap());
        let unreadable = || Err(io::Error::from(io::ErrorKind::PermissionDenied));
        assert!(group_write_is_private(&metadata, |_| true, unreadable).is_err());
        drop(_mode);
        let _mode = mora_test_support::ModeGuard::set(folder.path(), 0o755);
        let metadata = std::fs::metadata(folder.path()).unwrap();
        assert!(
            group_write_is_private(&metadata, |_| panic!("not asked"), || panic!("not asked"))
                .unwrap()
        );
    }
}
