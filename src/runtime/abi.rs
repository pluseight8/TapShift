//! ABI declarations from Android and the ABI selected for an installed package.

pub(super) fn declares_arm64(abilist: &str) -> bool {
    abilist.lines().count() == 1 && abilist.split(',').any(|value| value.trim() == "arm64-v8a")
}

pub(super) fn bridge_configured(bridge: &str) -> bool {
    let bridge = bridge.trim();
    !bridge.is_empty() && bridge != "0" && !bridge.contains(char::is_whitespace)
}

fn known_abi(value: &str) -> bool {
    matches!(
        value,
        "arm64-v8a" | "armeabi-v7a" | "armeabi" | "x86_64" | "x86" | "riscv64" | "mips64" | "mips"
    )
}

pub(super) fn android_support(
    abilist: &str,
    bridge: Option<&str>,
    host_arch: &str,
) -> Option<String> {
    let advertised = || abilist.split(',').map(str::trim);
    if !advertised().any(known_abi) || abilist.lines().count() != 1 {
        return None;
    }

    let x86_64 = advertised().any(|abi| abi == "x86_64");
    let arm64 = advertised().any(|abi| abi == "arm64-v8a");
    let x86_label = if x86_64 {
        "заявлен"
    } else {
        "не заявлен"
    };
    let arm_label = if arm64 {
        "заявлен"
    } else {
        "не заявлен"
    };
    let mut support = format!("x86-64 {x86_label} · ARM64 {arm_label}");

    if (host_arch == "x86_64" && arm64) || (host_arch == "aarch64" && x86_64) {
        // AndroidRuntime uses "0" to disable ART's Native Bridge. A library
        // property reports configuration, without demonstrating it can load a game.
        support.push_str(match bridge.map(str::trim) {
            Some("0") => " · Native Bridge отключён",
            Some(name) if bridge_configured(name) => " · Native Bridge настроен",
            _ => " · состояние Native Bridge неизвестно",
        });
    }
    Some(support)
}

pub(super) fn gles_version(value: &str) -> Option<(u32, u32)> {
    let value = value.trim().parse::<u32>().ok()?;
    let major = value >> 16;
    (major != 0).then_some((major, value & 0xffff))
}

pub(super) const NAMED_CRITICAL_SDK: u32 = 33;

pub(super) fn arm64_probe_result(output: &str, seed: u64, rounds: u32, sdk: u32) -> Option<u64> {
    if !(1..=1_000_000).contains(&rounds) {
        return None;
    }
    let mut codes = output
        .lines()
        .filter_map(|line| line.strip_prefix("INSTRUMENTATION_CODE: "));
    if codes.next() != Some("-1") || codes.next().is_some() {
        return None;
    }
    let value = |key| {
        let mut matches = output.lines().filter_map(|line| {
            let (field, value) = line
                .strip_prefix("INSTRUMENTATION_RESULT: ")?
                .split_once('=')?;
            (field == key).then_some(value)
        });
        let value = matches.next()?;
        matches.next().is_none().then_some(value)
    };
    if value("tapshift_arm64") != Some("pass")
        || value("tapshift_jni") != Some("pass")
        || value("seed")?.parse::<u64>().ok()? != seed
        || value("rounds")?.parse::<u32>().ok()? != rounds
        || !declares_arm64(value("abis")?)
    {
        return None;
    }
    // Both registered functions have the same Java signature. ART passes
    // JNIEnv* and jclass only to the non-critical one.
    const STEP: u64 = 0x9e3779b97f4a7c15;
    const MULTIPLIER: u64 = 0xd6e8feb86659fd93;
    let mix = |input: u64, i: u32| {
        input
            .wrapping_add(STEP + u64::from(i))
            .rotate_right(17)
            .wrapping_mul(MULTIPLIER)
    };
    let hex = |key| u64::from_str_radix(value(key)?, 16).ok();
    if hex("registered")? != mix(seed, rounds)
        || hex("critical")? != mix(seed ^ MULTIPLIER, rounds)
        || (sdk >= NAMED_CRITICAL_SDK && hex("critical_by_name")? != mix(seed ^ STEP, rounds))
    {
        return None;
    }
    let reference = (0..rounds).fold(seed, mix);
    if hex("actual")? != reference || hex("expected")? != reference {
        return None;
    }
    value("native_elapsed_ns")?.parse().ok()
}

pub(super) fn installed_package_abi<'a>(
    dump: &'a str,
    package: &str,
    active_user: u32,
) -> Option<&'a str> {
    // PackageManager can also print hidden system packages with the same header.
    // Read only the active package list and only the requested package's record.
    let mut packages = dump
        .lines()
        .skip_while(|line| line.trim_end() != "Packages:")
        .skip(1)
        .take_while(|line| line.is_empty() || line.starts_with("  "));
    packages.find(|line| {
        line.strip_prefix("  Package [")
            .and_then(|record| record.split_once("] ("))
            .is_some_and(|(name, _)| name == package)
    })?;

    let user_prefix = format!("User {active_user}:");
    let mut installed = false;
    let mut primary_abi = None;
    for field in packages.map_while(|line| line.strip_prefix("    ")) {
        if let Some(value) = field.strip_prefix("primaryCpuAbi=") {
            primary_abi = Some(value.trim()).filter(|value| known_abi(value));
        }
        if let Some(state) = field.strip_prefix(&user_prefix) {
            installed = state
                .split_ascii_whitespace()
                .any(|flag| flag == "installed=true");
        }
    }
    primary_abi.filter(|_| installed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distinguishes_native_abi_from_advertised_cross_arch_abi() {
        assert_eq!(
            android_support("x86_64,x86", Some("0"), "x86_64").as_deref(),
            Some("x86-64 заявлен · ARM64 не заявлен")
        );
        assert_eq!(
            android_support("arm64-v8a,armeabi-v7a", Some("0"), "aarch64").as_deref(),
            Some("x86-64 не заявлен · ARM64 заявлен")
        );
        assert_eq!(
            android_support("x86_64,arm64-v8a", Some("libndk_translation.so"), "x86_64").as_deref(),
            Some("x86-64 заявлен · ARM64 заявлен · Native Bridge настроен")
        );
        assert_eq!(
            android_support("x86_64,arm64-v8a", Some("0"), "x86_64").as_deref(),
            Some("x86-64 заявлен · ARM64 заявлен · Native Bridge отключён")
        );
        assert!(android_support("", None, "x86_64").is_none());
    }

    #[test]
    fn reads_primary_abi_only_for_exact_package_in_active_android_profile() {
        let dump = "Packages:\n  Package [com.game.extra] (a):\n    primaryCpuAbi=x86_64\n    User 0: installed=true\n  Package [com.game] (b):\n    primaryCpuAbi=arm64-v8a\n    secondaryCpuAbi=armeabi-v7a\n    User 0: installed=false\n    User 10: ceDataInode=4 installed=true hidden=false\n\nHidden system packages:\n  Package [com.game] (c):\n    primaryCpuAbi=x86_64\n    User 0: installed=true\n";
        assert_eq!(
            installed_package_abi(dump, "com.game", 10),
            Some("arm64-v8a")
        );
        assert_eq!(
            installed_package_abi(dump, "com.game.extra", 0),
            Some("x86_64")
        );
        assert_eq!(installed_package_abi(dump, "com.game", 0), None);
        assert_eq!(installed_package_abi(dump, "com.game", 1), None);
        assert_eq!(installed_package_abi(dump, "com.gam", 10), None);
    }

    #[test]
    fn missing_primary_abi_stays_unknown() {
        let dump = "Packages:\n  Package [com.game] (a):\n    primaryCpuAbi=null\n    secondaryCpuAbi=x86\n    User 0: installed=true\n";
        assert_eq!(installed_package_abi(dump, "com.game", 0), None);
    }

    #[test]
    fn arm64_execution_requires_a_completed_matching_challenge() {
        let good = "INSTRUMENTATION_RESULT: tapshift_arm64=pass\r\n\
            INSTRUMENTATION_RESULT: tapshift_jni=pass\n\
            INSTRUMENTATION_RESULT: registered=22de775b7c40785\n\
            INSTRUMENTATION_RESULT: critical=6cfc05e05a0cfd76\n\
            INSTRUMENTATION_RESULT: critical_by_name=c5e82870fe320e84\n\
            INSTRUMENTATION_RESULT: abis=x86_64,arm64-v8a\n\
            INSTRUMENTATION_RESULT: seed=734126251\nINSTRUMENTATION_RESULT: rounds=200000\n\
            INSTRUMENTATION_RESULT: actual=3c7d294ee20d2b08\n\
            INSTRUMENTATION_RESULT: expected=3c7d294ee20d2b08\n\
            INSTRUMENTATION_RESULT: native_elapsed_ns=1000\nINSTRUMENTATION_CODE: -1";
        let parse = |output: &str| arm64_probe_result(output, 734_126_251, 200_000, 33);
        assert_eq!(parse(good), Some(1000));
        assert!(arm64_probe_result(good, 1, 200_000, 33).is_none());
        let older = good.replace(
            "INSTRUMENTATION_RESULT: critical_by_name=c5e82870fe320e84\n",
            "",
        );
        assert_eq!(
            arm64_probe_result(&older, 734_126_251, 200_000, 32),
            Some(1000)
        );
        assert!(arm64_probe_result(&older, 734_126_251, 200_000, 34).is_none());
        assert!(parse(&good.replace("actual=3c7d294ee20d2b08", "actual=1")).is_none());
        assert!(parse(&good.replace("CODE: -1", "CODE: 0")).is_none());
        assert!(parse(&good.replace("arm64-v8a", "arm64-v8a-extra")).is_none());
        for field in [
            "tapshift_jni=pass",
            "registered=22de775b7c40785",
            "critical=6cfc05e05a0cfd76",
            "critical_by_name=c5e82870fe320e84",
        ] {
            assert!(parse(&good.replace(field, "")).is_none());
            assert!(parse(&format!("INSTRUMENTATION_RESULT: {field}\n{good}")).is_none());
        }
        assert!(parse(&good.replace("6cfc05e05a0cfd76", "22de775b7c40785")).is_none());
        assert!(parse(&good.replace("c5e82870fe320e84", "6cfc05e05a0cfd76")).is_none());
        assert!(parse(&good.replace("22de775b7c40785", "0")).is_none());
    }

    #[test]
    fn decodes_graphics_version_declared_by_android() {
        assert_eq!(gles_version("196610"), Some((3, 2)));
        assert_eq!(gles_version("0"), None);
        assert!(!bridge_configured("0"));
        assert!(!declares_arm64("x86_64,x86"));
    }
}
