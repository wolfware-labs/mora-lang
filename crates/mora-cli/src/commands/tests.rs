use super::*;

#[cfg(unix)]
#[test]
fn launch_preserves_native_argument_bytes_and_signal_status() {
    use std::os::unix::ffi::OsStringExt;

    let args: Vec<OsString> = [
        OsString::from("-c"),
        OsString::from("test \"$1\" = --verbose && test \"$2\" = \"$(printf '\\377')\" || exit 99; kill -TERM $$"),
        OsString::from("mora-test"),
        OsString::from("--verbose"),
        OsString::from_vec(vec![0xff]),
    ].into_iter().collect();
    let status = launch(Path::new("/bin/sh"), &args).unwrap();
    assert_eq!(status, 143);
}

#[cfg(windows)]
#[test]
fn launch_preserves_all_windows_status_bits() {
    let args = ["/C", "exit", "/B", "305419896"].map(OsString::from);
    let status = launch(Path::new("cmd.exe"), &args).unwrap();
    assert_eq!(status, 305419896);
}
