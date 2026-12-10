use std::{env, fs, io, io::Write as _, path::PathBuf};

fn path(name: &str) -> io::Result<PathBuf> {
    #[cfg(windows)]
    let base = env::var_os("APPDATA")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute());
    #[cfg(target_os = "linux")]
    let base = env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| {
            env::var_os("HOME")
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
                .map(|path| path.join(".config"))
        });
    base.map(|path| path.join("TapShift").join(name))
        .ok_or_else(|| io::Error::other("не найден каталог настроек пользователя"))
}

pub fn read(name: &str) -> io::Result<String> {
    fs::read_to_string(path(name)?)
}

pub fn write(name: &str, data: &str) -> io::Result<()> {
    let path = path(name)?;
    let dir = path.parent().expect("settings path has a parent");
    fs::create_dir_all(dir)?;
    let mut temporary = tempfile::NamedTempFile::new_in(dir)?;
    temporary.write_all(data.as_bytes())?;
    temporary.as_file().sync_all()?;
    temporary.persist(path)?;
    Ok(())
}
