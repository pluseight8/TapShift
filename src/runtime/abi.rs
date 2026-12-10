//! ABI declarations from Android and the ABI selected for an installed package.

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
            Some(name) if !name.is_empty() && !name.contains(char::is_whitespace) => {
                " · Native Bridge настроен"
            }
            _ => " · состояние Native Bridge неизвестно",
        });
    }
    Some(support)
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
}
