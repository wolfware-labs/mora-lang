use mora_codegen::Optimize;
use mora_pkg::{DebugInfo, ProfileKeys};
use mora_target::RuntimeBuild;

use crate::{Profile, ProfileName};

#[test]
fn named_profiles_have_the_standard_defaults() {
    let dev = Profile::dev();
    assert_eq!(dev.name, ProfileName::Dev);
    assert_eq!(dev.runtime, RuntimeBuild::Debug);
    assert_eq!(dev.settings.optimize, Optimize::None);
    assert!(dev.settings.overflow_checks);

    let release = Profile::release();
    assert_eq!(release.name, ProfileName::Release);
    assert_eq!(release.runtime, RuntimeBuild::Release);
    assert_eq!(release.settings.optimize, Optimize::Speed);
    assert!(!release.settings.overflow_checks);
}

#[test]
fn written_runtime_and_overflow_settings_override_independently() {
    let release = Profile::release().with(&ProfileKeys {
        runtime: Some(RuntimeBuild::Debug),
        ..ProfileKeys::default()
    });
    assert_eq!(release.runtime, RuntimeBuild::Debug);
    assert!(!release.settings.overflow_checks);
    assert_eq!(release.settings.optimize, Optimize::Speed);

    let dev = Profile::dev().with(&ProfileKeys {
        overflow_checks: Some(false),
        debug_info: Some(DebugInfo::Lines),
        ..ProfileKeys::default()
    });
    assert_eq!(dev.runtime, RuntimeBuild::Debug);
    assert_eq!(dev.settings.optimize, Optimize::None);
    assert!(!dev.settings.overflow_checks);
}
