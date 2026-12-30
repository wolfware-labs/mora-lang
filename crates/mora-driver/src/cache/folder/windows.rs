//! The accepted subset of Windows security descriptors for private cache storage.

use std::fs::File;
use std::io;

use windows_permissions::constants::{SeObjectType, SecurityInformation};
use windows_permissions::utilities::current_process_sid;
use windows_permissions::wrappers::{
    ConvertSecurityDescriptorToStringSecurityDescriptor, ConvertStringSidToSid,
    GetSecurityDescriptorOwner, GetSecurityInfo,
};
use windows_permissions::{LocalBox, SecurityDescriptor, Sid};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ALL_ACCESS, FILE_GENERIC_EXECUTE, FILE_GENERIC_READ, FILE_GENERIC_WRITE,
};

const SECURITY: SecurityInformation = SecurityInformation::Owner.union(SecurityInformation::Dacl);
const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const GENERIC_EXECUTE: u32 = 0x2000_0000;
const GENERIC_ALL: u32 = 0x1000_0000;
const TRAVERSE: u32 = FILE_GENERIC_READ | FILE_GENERIC_EXECUTE | GENERIC_READ | GENERIC_EXECUTE;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Policy {
    Private,
    Ancestor,
}

pub(super) fn private_descriptor(file: &File, policy: Policy) -> io::Result<()> {
    let user = current_process_sid()?;
    let descriptor = GetSecurityInfo(file, SeObjectType::SE_FILE_OBJECT, SECURITY)?;
    check_descriptor(&descriptor, &user, policy)
}

fn check_descriptor(desc: &SecurityDescriptor, user: &Sid, policy: Policy) -> io::Result<()> {
    let owner = GetSecurityDescriptorOwner(desc)?.ok_or_else(untrusted)?;
    if owner != user && (policy == Policy::Private || !is_system(owner)) {
        return Err(untrusted());
    }

    let sddl = ConvertSecurityDescriptorToStringSecurityDescriptor(desc, SECURITY)?;
    let sddl = sddl.to_str().ok_or_else(untrusted)?;
    let (owner, dacl) = sddl.split_once("D:").ok_or_else(untrusted)?;
    if !owner.starts_with("O:") || !check_dacl(dacl, user, policy) {
        return Err(untrusted());
    }
    Ok(())
}

/// The account the SDDL text `trustee` names, written as a SID or as an
/// alias: Windows writes some accounts as aliases (`SY`, `BA`, and `LA` for
/// the local administrator), so a trustee is compared by its SID, never by
/// its spelling.
fn trustee_sid(trustee: &str) -> Option<LocalBox<Sid>> {
    ConvertStringSidToSid(trustee).ok()
}

/// Whether `sid` is the local system or the administrators group.
fn is_system(sid: &Sid) -> bool {
    ["S-1-5-18", "S-1-5-32-544"]
        .into_iter()
        .any(|system| ConvertStringSidToSid(system).is_ok_and(|system| *system == *sid))
}

fn check_dacl(mut dacl: &str, user: &Sid, policy: Policy) -> bool {
    while let Some(flag) = ["P", "AR", "AI"]
        .into_iter()
        .find(|flag| dacl.starts_with(flag))
    {
        dacl = &dacl[flag.len()..];
    }
    let mut effective = false;
    while let Some(ace) = dacl.strip_prefix('(') {
        let Some((ace, rest)) = ace.split_once(')') else {
            return false;
        };
        let mut parts = ace.split(';');
        let (Some("A"), Some(flags), Some(rights), Some(""), Some(""), Some(trustee), None) = (
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
        ) else {
            return false;
        };
        let (flags, remainder) = flags.as_bytes().as_chunks::<2>();
        if trustee.is_empty()
            || !remainder.is_empty()
            || !flags
                .iter()
                .all(|flag| matches!(flag, b"OI" | b"CI" | b"NP" | b"IO" | b"ID"))
        {
            return false;
        }
        let Some(rights) = access_mask(rights) else {
            return false;
        };
        let Some(trustee) = trustee_sid(trustee) else {
            return false;
        };
        let inherit_only = flags.contains(b"IO");
        let trusted = *trustee == *user || is_system(&trustee);
        let creator = inherit_only
            && trustee_sid("S-1-3-0").is_some_and(|creator_owner| *creator_owner == *trustee);
        if !trusted && (policy == Policy::Private || !creator && rights & !TRAVERSE != 0) {
            return false;
        }
        effective |= trusted && !inherit_only;
        dacl = rest;
    }
    dacl.is_empty() && effective
}

fn access_mask(mask: &str) -> Option<u32> {
    if let Some(hex) = mask.strip_prefix("0x") {
        return u32::from_str_radix(hex, 16).ok();
    }
    let (rights, remainder) = mask.as_bytes().as_chunks::<2>();
    if rights.is_empty() || !remainder.is_empty() {
        return None;
    }
    rights.iter().try_fold(0, |bits, right| {
        Some(
            bits | match right {
                b"FA" => FILE_ALL_ACCESS,
                b"FR" => FILE_GENERIC_READ,
                b"FW" => FILE_GENERIC_WRITE,
                b"FX" => FILE_GENERIC_EXECUTE,
                b"GR" => GENERIC_READ,
                b"GW" => GENERIC_WRITE,
                b"GX" => GENERIC_EXECUTE,
                b"GA" => GENERIC_ALL,
                b"RC" => 0x0002_0000,
                b"SD" => 0x0001_0000,
                b"WD" => 0x0004_0000,
                b"WO" => 0x0008_0000,
                _ => return None,
            },
        )
    })
}

fn untrusted() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "cache folder security descriptor is not private",
    )
}

#[cfg(test)]
#[path = "windows/tests.rs"]
mod tests;
