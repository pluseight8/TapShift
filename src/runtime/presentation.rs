use super::{command::run, lifecycle::uid};
use std::{
    env, fs,
    io::{self, Write},
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    time::Instant,
};

pub(super) const MULTI_WINDOWS: &str = "persist.waydroid.multi_windows";
const SUBSURFACE: &str = "persist.waydroid.use_subsurface";
const ROOTFS: &str = "/var/lib/waydroid/rootfs";
const WAYLAND_LAYOUT: &str = "wayland_keyboard.kl";
const DEVICE_LAYOUTS: &[&str] = &[
    "Vendor_0001_Product_0001_Version_0001.kl",
    "Vendor_0001_Product_0001.kl",
    WAYLAND_LAYOUT,
];

pub(super) struct WindowSetup {
    properties: Vec<(&'static str, &'static str)>,
    keyboard: Option<(PathBuf, String)>,
}

impl WindowSetup {
    pub(super) fn inspect(deadline: Instant) -> Result<Self, String> {
        let desktop = env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
        let properties = window_changes(&desktop, |key| {
            run("waydroid", &["prop", "get", key], deadline)
        })?;
        Ok(Self {
            properties,
            keyboard: keyboard_layout(),
        })
    }

    pub(super) fn is_ready(&self) -> bool {
        self.properties.is_empty() && self.keyboard.is_none()
    }

    pub(super) fn apply(self, deadline: Instant) -> Result<(), String> {
        if let Some((path, layout)) = self.keyboard {
            install_layout(&path, &layout)
                .map_err(|error| format!("Не удалось настроить клавиатуру Waydroid: {error}"))?;
        }
        for (key, value) in self.properties {
            run("waydroid", &["prop", "set", key, value], deadline)?;
            if run("waydroid", &["prop", "get", key], deadline)? != value {
                return Err(format!("Waydroid не сохранил настройку {key}."));
            }
        }
        Ok(())
    }
}

fn enabled(value: &str) -> bool {
    matches!(value, "1" | "y" | "yes" | "on" | "true")
}

fn window_changes(
    desktop: &str,
    mut property: impl FnMut(&str) -> Result<String, String>,
) -> Result<Vec<(&'static str, &'static str)>, String> {
    let gnome = desktop.split(':').any(|name| {
        name.eq_ignore_ascii_case("gnome") || name.eq_ignore_ascii_case("gnome-classic")
    });
    let multiple = enabled(&property(MULTI_WINDOWS)?);
    if !gnome {
        return Ok(if multiple {
            Vec::new()
        } else {
            vec![(MULTI_WINDOWS, "true")]
        });
    }

    // On Mutter, multi-window composition can map transparent top-level
    // surfaces for an entire Android display. The composited client framebuffer
    // uses a single bounded Wayland surface.
    let mut changes = Vec::new();
    if multiple {
        changes.push((MULTI_WINDOWS, "false"));
    }
    if !matches!(
        property(SUBSURFACE)?.as_str(),
        "0" | "n" | "no" | "off" | "false"
    ) {
        changes.push((SUBSURFACE, "false"));
    }
    // HWC calibrates a maximized surface. A hard-coded width/height can
    // contradict xdg_toplevel.configure and abort SurfaceFlinger at boot.
    // Leave both unset for compositor sizing, or keep the user's overrides.
    Ok(changes)
}

fn keyboard_layout() -> Option<(PathBuf, String)> {
    // The host rootfs belongs to the stock service. Its keymap must never
    // be copied into an Android profile mounted in a separate namespace.
    if super::waydroid_profile::active_data_home().ok()?.is_some() {
        return None;
    }
    let home = env::var_os("HOME").map(PathBuf::from)?;
    let data = env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| home.join(".local/share"));
    let system = data.join("waydroid/data/system");
    let owner = fs::metadata(&system).ok()?;
    if !owner.is_dir() || owner.uid() != uid().ok()? {
        return None;
    }
    let data_layouts = system.join("devices/keylayout");
    let root = Path::new(ROOTFS);
    let built_in = ["system", "vendor", "product", "system_ext", "odm"]
        .map(|partition| root.join(partition).join("usr/keylayout"));
    if std::iter::once(&data_layouts)
        .chain(built_in.iter())
        .any(|directory| {
            DEVICE_LAYOUTS
                .iter()
                .any(|name| directory.join(name).exists())
        })
    {
        return None;
    }

    let source = fs::read_to_string(root.join("system/usr/keylayout/Generic.kl")).ok()?;
    without_super(&source).map(|layout| (data_layouts.join(WAYLAND_LAYOUT), layout))
}

fn without_super(source: &str) -> Option<String> {
    let mut skipped = false;
    let mut result = String::from("# TapShift: host Super is left to the desktop.\n");
    for line in source.split_inclusive('\n') {
        let mut tokens = line.split_whitespace();
        if tokens.next() == Some("key")
            && matches!(
                (tokens.next(), tokens.next()),
                (Some("125"), Some("META_LEFT")) | (Some("126"), Some("META_RIGHT"))
            )
        {
            skipped = true;
        } else {
            result.push_str(line);
        }
    }
    skipped.then_some(result)
}

fn install_layout(path: &Path, layout: &str) -> io::Result<()> {
    let directory = path.parent().expect("device layout directory");
    fs::create_dir_all(directory)?;
    let mut temporary = tempfile::NamedTempFile::new_in(directory)?;
    temporary.write_all(layout.as_bytes())?;
    temporary
        .as_file()
        .set_permissions(fs::Permissions::from_mode(0o644))?;
    match temporary.persist_noclobber(path) {
        Ok(_) => Ok(()),
        Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(error.error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gnome_keeps_wayland_calibration_and_existing_user_dimensions() {
        for subsurface in ["", "true"] {
            let changes = window_changes("Bazzite:GNOME", |key| {
                Ok(match key {
                    MULTI_WINDOWS => "true",
                    SUBSURFACE => subsurface,
                    _ => panic!("no geometry override for {key}"),
                }
                .into())
            })
            .unwrap();
            assert_eq!(
                changes,
                vec![(MULTI_WINDOWS, "false"), (SUBSURFACE, "false")]
            );
        }
        assert!(
            window_changes("GNOME", |_| Ok("false".into()))
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            window_changes("KDE", |_| Ok("false".into())).unwrap(),
            vec![(MULTI_WINDOWS, "true")]
        );
    }

    #[test]
    fn keeps_other_key_codes_and_non_default_user_mappings() {
        let input = "key 125 META_LEFT\nkey 126 META_RIGHT\nkey 125 BACK\nkey 1250 F1\nkey 30 A\n";
        let result = without_super(input).unwrap();
        assert!(result.ends_with("key 125 BACK\nkey 1250 F1\nkey 30 A\n"));
        assert!(!result.contains("META_"));
        assert!(without_super("key 30 A\n").is_none());
    }
}
