//! The accepted subset of Windows security descriptors for key storage.

use std::fs::File;
use std::io;

use windows_permissions::constants::{SeObjectType, SecurityInformation};
use windows_permissions::utilities::current_process_sid;
use windows_permissions::wrappers::{
    ConvertSecurityDescriptorToStringSecurityDescriptor, ConvertSidToStringSid,
    GetSecurityDescriptorOwner, GetSecurityInfo,
};
use windows_permissions::{SecurityDescriptor, Sid};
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
    if owner != user {
        if policy == Policy::Private {
            return Err(untrusted());
        }
        let owner = ConvertSidToStringSid(owner)?;
        if !owner.to_str().is_some_and(system_trustee) {
            return Err(untrusted());
        }
    }

    let user = ConvertSidToStringSid(user)?;
    let user = user.to_str().ok_or_else(untrusted)?;
    let sddl = ConvertSecurityDescriptorToStringSecurityDescriptor(desc, SECURITY)?;
    let sddl = sddl.to_str().ok_or_else(untrusted)?;
    let (owner, dacl) = sddl.split_once("D:").ok_or_else(untrusted)?;
    if !owner.starts_with("O:") || !check_dacl(dacl, user, policy) {
        return Err(untrusted());
    }
    Ok(())
}

fn system_trustee(sid: &str) -> bool {
    matches!(sid, "SY" | "S-1-5-18" | "BA" | "S-1-5-32-544")
}

fn check_dacl(mut dacl: &str, user: &str, policy: Policy) -> bool {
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
        let inherit_only = flags.contains(b"IO");
        let trusted = user == trustee || system_trustee(trustee);
        let creator = inherit_only && matches!(trustee, "CO" | "S-1-3-0");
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
        "cache key security descriptor is not private",
    )
}

#[cfg(test)]
#[path = "windows/tests.rs"]
mod tests;
