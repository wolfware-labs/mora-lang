//! Native security descriptors on key directory and file handles.

use std::fs::{self, File, OpenOptions};
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;

use mora_test_support::Scratch;
use windows_permissions::constants::{SeObjectType, SecurityInformation};
use windows_permissions::utilities::current_process_sid;
use windows_permissions::wrappers::{ConvertSidToStringSid, SetSecurityInfo};
use windows_permissions::{Acl, LocalBox, SecurityDescriptor};
use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS;

use super::*;

const READ_CONTROL: u32 = 0x0002_0000;
const WRITE_DAC: u32 = 0x0004_0000;
const WRITE_OWNER: u32 = 0x0008_0000;

fn descriptor_handle(path: &Path) -> File {
    OpenOptions::new()
        .access_mode(READ_CONTROL | WRITE_DAC | WRITE_OWNER)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
        .unwrap()
}

fn set_dacl(file: &mut File, dacl: Option<&Acl>) {
    SetSecurityInfo(
        file,
        SeObjectType::SE_FILE_OBJECT,
        SecurityInformation::Dacl | SecurityInformation::ProtectedDacl,
        None,
        None,
        dacl,
        None,
    )
    .unwrap();
}

#[test]
fn only_private_non_null_descriptors_are_accepted_for_key_storage() {
    let scratch = Scratch::new(std::env::temp_dir(), "mora-windows-key-descriptors");
    let directory = scratch.path().join("directory");
    let file = scratch.path().join("file");
    fs::create_dir(&directory).unwrap();
    File::create(&file).unwrap();
    let user = current_process_sid().unwrap();
    let sid = ConvertSidToStringSid(&user).unwrap();
    let sid = sid.to_str().unwrap();
    for path in [directory, file] {
        let mut handle = descriptor_handle(&path);
        SetSecurityInfo(
            &mut handle,
            SeObjectType::SE_FILE_OBJECT,
            SecurityInformation::Owner,
            Some(&user),
            None,
            None,
            None,
        )
        .unwrap();
        let private: LocalBox<SecurityDescriptor> =
            format!("D:P(A;OICI;FA;;;{sid})(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)")
                .parse()
                .unwrap();
        set_dacl(&mut handle, private.dacl());
        assert!(
            private_descriptor(&handle, Policy::Private).is_ok(),
            "{path:?}"
        );
        for broad in ["(A;OICI;FR;;;WD)", "(A;OICI;FW;;;BU)", "(A;;FA;;;AU)"] {
            let sd: LocalBox<SecurityDescriptor> =
                format!("D:P(A;OICI;FA;;;{sid}){broad}").parse().unwrap();
            set_dacl(&mut handle, sd.dacl());
            assert!(
                private_descriptor(&handle, Policy::Private).is_err(),
                "{path:?} {broad}"
            );
        }
        set_dacl(&mut handle, None);
        assert!(
            private_descriptor(&handle, Policy::Private).is_err(),
            "{path:?}"
        );
        set_dacl(&mut handle, private.dacl());
    }
}

#[test]
fn ownership_and_ancestor_write_access_are_checked() {
    let user = current_process_sid().unwrap();
    let sid = ConvertSidToStringSid(&user).unwrap();
    let sid = sid.to_str().unwrap();
    let wrong_owner: LocalBox<SecurityDescriptor> =
        format!("O:WDD:P(A;;FA;;;{sid})").parse().unwrap();
    assert!(check_descriptor(&wrong_owner, &user, Policy::Private).is_err());
    for (mask, accepted) in [
        ("FRFX", true),
        ("0x1200a9", true),
        ("FW", false),
        ("0x00040000", false),
    ] {
        let policy: LocalBox<SecurityDescriptor> =
            format!("O:{sid}D:P(A;;FA;;;{sid})(A;;{mask};;;BU)")
                .parse()
                .unwrap();
        assert_eq!(
            check_descriptor(&policy, &user, Policy::Ancestor).is_ok(),
            accepted,
            "{mask}"
        );
    }
}
