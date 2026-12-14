//! Settings for one local player. Only Linux event codes from this table
//! can be bound. System, modifier and function keys cannot produce touches.
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
#[cfg(any(test, feature = "desktop"))]
use std::fs;
use std::{
    env,
    fs::OpenOptions,
    io::{self, Read},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

const FILE: &str = "input-v2.json";
const MAX: u64 = 16 * 1024;
const BAD: &str = "Проверьте настройки управления в TapShift.";

pub const MOUSE: u16 = 0x110;
pub const F8: u16 = 66;
pub const KEYS: &[(u16, &str)] = &[
    (17, "W"),
    (30, "A"),
    (31, "S"),
    (32, "D"),
    (103, "↑"),
    (105, "←"),
    (108, "↓"),
    (106, "→"),
    (16, "Q"),
    (18, "E"),
    (19, "R"),
    (20, "T"),
    (21, "Y"),
    (22, "U"),
    (23, "I"),
    (24, "O"),
    (25, "P"),
    (33, "F"),
    (34, "G"),
    (35, "H"),
    (36, "J"),
    (37, "K"),
    (38, "L"),
    (44, "Z"),
    (45, "X"),
    (46, "C"),
    (47, "V"),
    (48, "B"),
    (49, "N"),
    (50, "M"),
    (2, "1"),
    (3, "2"),
    (4, "3"),
    (5, "4"),
    (6, "5"),
    (7, "6"),
    (8, "7"),
    (9, "8"),
    (10, "9"),
    (11, "0"),
    (57, "Пробел"),
    (MOUSE, "ЛКМ"),
    (MOUSE + 1, "ПКМ"),
    (MOUSE + 2, "Средняя"),
    (MOUSE + 3, "Мышь 4"),
    (MOUSE + 4, "Мышь 5"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Button {
    Rt,
    Lt,
    A,
    B,
    X,
    Y,
    Rb,
    Ls,
    Rs,
}
pub const BUTTONS: &[(Button, &str)] = &[
    (Button::Rt, "RT"),
    (Button::Lt, "LT"),
    (Button::A, "A"),
    (Button::B, "B"),
    (Button::X, "X"),
    (Button::Y, "Y"),
    (Button::Rb, "RB"),
    (Button::Ls, "LS"),
    (Button::Rs, "RS"),
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    version: u8,
    pub motion: [u16; 4],
    pub actions: [u16; 5],
    pub controller: [Button; 4],
    pub centers: [[u8; 2]; 5],
    pub radius: u8,
    pub dead_zone: u8,
    pub sensitivity: u8,
    pub cursor_speed: u16,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            version: 2,
            motion: [17, 30, 31, 32],
            actions: [MOUSE + 1, 57, 2, 3, MOUSE],
            controller: [Button::Rt, Button::Lt, Button::A, Button::B],
            centers: [[16, 76], [86, 74], [72, 81], [85, 91], [62, 86]],
            radius: 10,
            dead_zone: 15,
            sensitivity: 100,
            cursor_speed: 100,
        }
    }
}

fn base() -> Result<PathBuf> {
    let root = env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| {
            env::var_os("HOME")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .map(|p| p.join(".config"))
        })
        .context("Не найден каталог пользовательских настроек.")?;
    Ok(root.join("TapShift"))
}

fn read(directory: &Path, name: &str) -> Result<Option<String>> {
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags((rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32)
        .open(directory.join(name))
    {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).context(BAD),
    };
    ensure!(file.metadata()?.is_file(), BAD);
    let mut text = String::new();
    file.take(MAX + 1).read_to_string(&mut text)?;
    ensure!(text.len() <= MAX as usize, BAD);
    Ok(Some(text))
}

fn fields<const N: usize>(s: &str) -> Result<[&str; N]> {
    s.split_whitespace()
        .collect::<Vec<_>>()
        .try_into()
        .map_err(|_| anyhow::anyhow!(BAD))
}

fn unique<T: PartialEq>(array: &[T]) -> bool {
    array
        .iter()
        .enumerate()
        .all(|(i, x)| !array[..i].contains(x))
}

impl Settings {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.version == 2
                && (3..=25).contains(&self.radius)
                && self.dead_zone <= 45
                && (50..=200).contains(&self.sensitivity)
                && (25..=300).contains(&self.cursor_speed),
            BAD
        );
        let all: Vec<_> = self.motion.iter().chain(&self.actions).copied().collect();
        ensure!(
            self.motion.iter().all(|c| *c < MOUSE)
                && all.iter().all(|k| KEYS.iter().any(|(code, _)| code == k)),
            BAD
        );
        ensure!(
            unique(&all) && unique(&self.controller),
            "Одна клавиша или кнопка назначена дважды."
        );
        ensure!(unique(&self.centers), "Координаты кнопок совпадают.");
        for (i, pair) in self.centers.iter().enumerate() {
            let margin = if i < 3 { self.radius } else { 1 };
            ensure!(
                pair.iter().all(|v| (margin..=100 - margin).contains(v)),
                "Сдвиньте точки от края экрана или уменьшите радиус."
            );
        }
        Ok(())
    }

    pub fn load() -> Result<Self> {
        Self::read_from(&base()?)
    }

    fn read_from(dir: &Path) -> Result<Self> {
        let result = if let Some(json) = read(dir, FILE)? {
            serde_json::from_str(&json).context(BAD)?
        } else {
            Self::import(dir)?
        };
        result.validate()?;
        Ok(result)
    }

    // Reading the old three files has no side effects. Saving only ever
    // writes input-v2.json. The old installation retains its own bindings.
    fn import(dir: &Path) -> Result<Self> {
        let mut result = Self::default();
        if let Some(raw) = read(dir, "controls")? {
            let tokens: Vec<_> = raw.split_whitespace().collect();
            ensure!(matches!(tokens.len(), 4 | 6), BAD);
            for (dest, label) in result.motion.iter_mut().zip(&tokens) {
                *dest = KEYS
                    .iter()
                    .find(|(_, s)| s.eq_ignore_ascii_case(label))
                    .map(|k| k.0)
                    .or(match *label {
                        "ArrowUp" => Some(103),
                        "ArrowLeft" => Some(105),
                        "ArrowDown" => Some(108),
                        "ArrowRight" => Some(106),
                        _ => None,
                    })
                    .context(BAD)?;
            }
            if tokens.len() == 6 {
                result.dead_zone = tokens[4].parse()?;
                result.sensitivity = tokens[5].parse()?;
            }
        }
        if let Some(raw) = read(dir, "waydroid-controls")? {
            let parts = fields::<11>(&raw)?;
            result.radius = parts[0].parse()?;
            for (dest, text) in result.centers.iter_mut().flatten().zip(&parts[1..]) {
                *dest = text.parse()?;
            }
        }
        if let Some(raw) = read(dir, "waydroid-buttons")? {
            let parts = fields::<10>(&raw)?;
            ensure!(parts[0] == "v1", BAD);
            for (dest, code) in result.actions.iter_mut().zip(&parts[1..6]) {
                *dest = code.parse()?;
            }
            for (dest, label) in result.controller.iter_mut().zip(&parts[6..]) {
                *dest = BUTTONS
                    .iter()
                    .find(|(_, s)| s == label)
                    .map(|b| b.0)
                    .context(BAD)?;
            }
        }
        Ok(result)
    }

    #[cfg(feature = "desktop")]
    pub fn save(&self) -> Result<()> {
        self.save_to(&base()?)
    }

    #[cfg(any(feature = "desktop", test))]
    fn save_to(&self, dir: &Path) -> Result<()> {
        use std::{
            io::Write,
            os::unix::fs::{DirBuilderExt, MetadataExt},
        };
        self.validate()?;
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
        let meta = dir.symlink_metadata()?;
        ensure!(
            meta.is_dir()
                && meta.uid() == rustix::process::getuid().as_raw()
                && meta.mode() & 0o022 == 0,
            "Каталог TapShift доступен для записи другим пользователям."
        );
        let target = dir.join(FILE);
        if target.symlink_metadata().is_ok_and(|m| !m.is_file()) {
            anyhow::bail!(BAD)
        }
        let mut f = tempfile::NamedTempFile::new_in(dir)?;
        serde_json::to_writer_pretty(&mut f, self)?;
        writeln!(f)?;
        f.as_file().sync_all()?;
        f.persist(target)?;
        fs::File::open(dir)?.sync_all()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{MetadataExt, symlink};

    #[test]
    fn import_without_writing_until_saved() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        assert_eq!(Settings::read_from(d).unwrap(), Settings::default());
        fs::write(d.join("controls"), "W A S D\n12 135\n").unwrap();
        fs::write(
            d.join("waydroid-controls"),
            "9 15 75 82 73 70 80 85 91 62 86\n",
        )
        .unwrap();
        let old = "v1 272 16 275 18 273 RB X Y B\n";
        fs::write(d.join("waydroid-buttons"), old).unwrap();
        let settings = Settings::read_from(d).unwrap();
        assert_eq!(settings.sensitivity, 135);
        assert_eq!(settings.actions, [272, 16, 275, 18, 273]);
        assert_eq!(settings.controller[1], Button::X);
        assert_eq!(settings.centers[2], [70, 80]);
        assert!(!d.join(FILE).exists());
        settings.save_to(d).unwrap();
        assert_eq!(fs::read_to_string(d.join("waydroid-buttons")).unwrap(), old);
        assert_eq!(fs::metadata(d.join(FILE)).unwrap().mode() & 0o777, 0o600);
        assert_eq!(Settings::read_from(d).unwrap(), settings);
    }

    #[test]
    fn invalid_bindings_do_not_overwrite_a_working_layout() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Settings::default();
        config.save_to(dir.path()).unwrap();
        for code in [0, 1, 125, 126, 17, F8, 57, u16::MAX] {
            config.actions[0] = code;
            assert!(config.save_to(dir.path()).is_err());
        }
        assert_eq!(
            Settings::read_from(dir.path()).unwrap(),
            Settings::default()
        );
        config = Settings::default();
        config.controller[2] = Button::Lt;
        assert!(config.validate().is_err());
        config = Settings::default();
        config.centers[1] = [99, 99];
        assert!(config.validate().is_err());
    }

    #[test]
    fn refuse_corrupt_or_indirect_configuration() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let path = dir.join(FILE);
        fs::write(&path, "{").unwrap();
        assert!(Settings::read_from(dir).is_err());
        fs::write(&path, vec![b'a'; MAX as usize + 1]).unwrap();
        assert!(Settings::read_from(dir).is_err());
        fs::remove_file(&path).unwrap();
        symlink("target", &path).unwrap();
        assert!(Settings::read_from(dir).is_err());
        assert!(Settings::default().save_to(dir).is_err());
        assert!(!dir.join("target").exists());
    }
}
