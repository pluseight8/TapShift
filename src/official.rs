//! Hand off to the user's desktop. A successful handoff is not a game-start event.
use crate::game::BRAWL_STARS;

#[cfg(not(windows))]
pub fn open_play() -> Result<(), String> {
    use std::{io::ErrorKind, process::Command, sync::mpsc, thread, time::Duration};

    let url = BRAWL_STARS.play_url();
    for (command, args) in [
        ("gio", &["open", url.as_str()][..]),
        ("xdg-open", &[url.as_str()][..]),
    ] {
        let mut child = match Command::new(command).args(args).spawn() {
            Ok(child) => child,
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => return Err(format!("Не удалось вызвать {command}: {error}")),
        };
        // Some desktop openers remain attached until the browser closes. Reap the
        // child when it exits, but give the launcher back to the user promptly.
        let (sender, receiver) = mpsc::channel();
        thread::spawn(move || {
            let _ = sender.send(child.wait());
        });
        return match receiver.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(status)) if status.success() => Ok(()),
            Ok(Ok(status)) => Err(format!(
                "Не удалось открыть Google Play: {command} ({status})."
            )),
            Ok(Err(error)) => Err(format!("Ошибка ожидания {command}: {error}")),
            Err(_) => Err(format!(
                "{command} ещё не подтвердил открытие. Проверьте окно браузера."
            )),
        };
    }
    Err("Для открытия Google Play требуется gio или xdg-open и системный браузер.".into())
}

#[cfg(windows)]
pub use win::{game_shortcut_available, launch_game, open_play, windows_store};

#[cfg(any(windows, test))]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum WindowsStore {
    Client,
    Download,
}

#[cfg(any(windows, test))]
impl WindowsStore {
    fn for_services(installed: bool) -> Self {
        if installed {
            Self::Client
        } else {
            Self::Download
        }
    }

    fn address(self) -> String {
        match self {
            Self::Client => format!(
                "googleplaygames://deeplink/details?id={}",
                BRAWL_STARS.package
            ),
            Self::Download => "https://play.google.com/googleplaygames".into(),
        }
    }

    pub fn require_client(self) -> Result<(), String> {
        match self {
            Self::Client => Ok(()),
            Self::Download => Err(
                "Установите Google Play Игры для ПК через раздел Google Play или команду tapshift store."
                    .into(),
            ),
        }
    }

    #[cfg(windows)]
    pub fn open(self) -> Result<&'static str, String> {
        win::open(&self.address())?;
        Ok(match self {
            Self::Client => {
                "Windows приняла запрос на открытие карточки Brawl Stars. Если карточка не открылась, найдите игру в клиенте Google Play Игры для ПК."
            }
            Self::Download => "Запрос на открытие официальной страницы загрузки передан браузеру.",
        })
    }
}

#[cfg(any(windows, test))]
fn game_uri(text: &str) -> Option<&str> {
    let query = text.strip_prefix("googleplaygames://launch/?")?;
    let (mut game, mut player, mut library) = (false, false, false);
    for field in query.split('&') {
        let (key, value) = field.split_once('=')?;
        let numeric =
            !value.is_empty() && value.len() <= 10 && value.bytes().all(|c| c.is_ascii_digit());
        match key {
            "id" if !game && value == BRAWL_STARS.package => game = true,
            "pid" if !player && numeric => player = true,
            "lid" if !library && numeric => library = true,
            _ => return None,
        }
    }
    (game && player).then_some(text)
}

#[cfg(any(windows, test))]
fn internet_shortcut(bytes: &[u8]) -> Option<String> {
    let text = if let Some(raw) = bytes.strip_prefix(&[0xff, 0xfe]) {
        let (pairs, remainder) = raw.as_chunks::<2>();
        if !remainder.is_empty() {
            return None;
        }
        let chars = pairs
            .iter()
            .copied()
            .map(u16::from_le_bytes)
            .collect::<Vec<_>>();
        String::from_utf16(&chars).ok()?
    } else {
        std::str::from_utf8(bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes))
            .ok()?
            .to_owned()
    };
    let mut section = false;
    let mut address = None;
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            section = line.eq_ignore_ascii_case("[InternetShortcut]");
        } else if section
            && let Some((key, value)) = line.split_once('=')
            && key.trim().eq_ignore_ascii_case("URL")
        {
            if address.is_some() {
                return None;
            }
            address = Some(game_uri(value.trim())?.to_owned());
        }
    }
    address
}

#[cfg(windows)]
mod win {
    use super::{BRAWL_STARS, WindowsStore, game_uri, internet_shortcut};
    use std::{
        ffi::OsString,
        fs::{self, File},
        io::{self, Read},
        os::windows::ffi::OsStringExt,
        path::{Path, PathBuf},
    };
    use windows::{
        Win32::{
            Foundation::{
                ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS, RPC_E_CHANGED_MODE,
            },
            System::{
                Com::*,
                Registry::{
                    HKEY, HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE, KEY_WOW64_32KEY, KEY_WOW64_64KEY,
                    RegCloseKey, RegOpenKeyExW,
                },
            },
            UI::{Shell::*, WindowsAndMessaging::SW_SHOWNORMAL},
        },
        core::{GUID, HSTRING, Interface, PCWSTR, PWSTR, w},
    };

    struct Apartment(bool);

    impl Apartment {
        fn enter() -> Result<Self, String> {
            // Shell APIs expect a COM apartment on the calling thread.
            let hr =
                unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
            if hr == RPC_E_CHANGED_MODE {
                return Ok(Self(false));
            }
            hr.ok().map_err(|error| error.to_string())?;
            Ok(Self(true))
        }
    }

    impl Drop for Apartment {
        fn drop(&mut self) {
            if self.0 {
                unsafe { CoUninitialize() };
            }
        }
    }

    fn take_shell_string(value: PWSTR) -> Option<OsString> {
        if value.is_null() {
            return None;
        }
        // Both SHGetKnownFolderPath and SHGetNameFromIDList return CoTaskMem strings.
        unsafe {
            let string = OsString::from_wide(value.as_wide());
            CoTaskMemFree(Some(value.0.cast()));
            Some(string)
        }
    }

    pub(super) fn open(address: &str) -> Result<(), String> {
        let _apartment = Apartment::enter()?;
        let result = unsafe {
            ShellExecuteW(
                None,
                w!("open"),
                &HSTRING::from(address),
                PCWSTR::null(),
                PCWSTR::null(),
                SW_SHOWNORMAL,
            )
        };
        let code = result.0 as isize;
        if code > 32 {
            Ok(())
        } else {
            Err(format!(
                "Windows не открыл ссылку (ShellExecute {code}). Проверьте зарегистрированный обработчик."
            ))
        }
    }

    pub fn open_play() -> Result<(), String> {
        open(&BRAWL_STARS.play_url())
    }

    pub fn windows_store() -> Result<WindowsStore, String> {
        // Google documents this marker as an installation check for Play Games Services.
        let mut first_error = None;
        for view in [KEY_WOW64_64KEY, KEY_WOW64_32KEY] {
            let mut key = HKEY::default();
            let status = unsafe {
                RegOpenKeyExW(
                    HKEY_LOCAL_MACHINE,
                    w!(r"SOFTWARE\Google\Play Games Services"),
                    None,
                    KEY_QUERY_VALUE | view,
                    &mut key,
                )
            };
            match status {
                ERROR_SUCCESS => {
                    let _ = unsafe { RegCloseKey(key) };
                    return Ok(WindowsStore::for_services(true));
                }
                ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => {}
                _ => {
                    first_error.get_or_insert(status);
                }
            }
        }
        if let Some(error) = first_error {
            return Err(format!(
                "Не удалось проверить наличие служб Google Play Игр для ПК. {}",
                io::Error::from_raw_os_error(error.0 as i32)
            ));
        }
        Ok(WindowsStore::for_services(false))
    }

    fn read_link(path: &Path) -> Option<String> {
        // Only inspect the stored target. Never resolve a missing link, invoke the shortcut,
        // or execute its target or command line. Only a complete game URI reaches open().
        unsafe {
            let link: IShellLinkW =
                CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
            let file: IPersistFile = link.cast().ok()?;
            file.Load(&HSTRING::from(path.as_os_str()), STGM_READ)
                .ok()?;
            let mut args = vec![0u16; 32768];
            if link.GetArguments(&mut args).is_ok() {
                let end = args.iter().position(|&c| c == 0)?;
                let args = String::from_utf16(&args[..end]).ok()?;
                let arg = args
                    .strip_prefix('"')
                    .and_then(|s| s.strip_suffix('"'))
                    .unwrap_or(&args);
                if let Some(uri) = game_uri(arg) {
                    return Some(uri.to_owned());
                }
            }
            let pidl = link.GetIDList().ok()?;
            if pidl.is_null() {
                return None;
            }
            let target = [SIGDN_URL, SIGDN_DESKTOPABSOLUTEPARSING]
                .into_iter()
                .find_map(|format| {
                    let text = take_shell_string(SHGetNameFromIDList(pidl, format).ok()?)?
                        .into_string()
                        .ok()?;
                    game_uri(&text).map(str::to_owned)
                });
            CoTaskMemFree(Some(pidl.cast()));
            target
        }
    }

    fn shortcut(path: &Path) -> Option<String> {
        let extension = path.extension()?.to_str()?;
        if extension.eq_ignore_ascii_case("lnk") {
            return read_link(path);
        }
        if !extension.eq_ignore_ascii_case("url") {
            return None;
        }
        let mut bytes = Vec::new();
        File::open(path)
            .ok()?
            .take(65537)
            .read_to_end(&mut bytes)
            .ok()?;
        if bytes.len() > 65536 {
            return None;
        }
        internet_shortcut(&bytes)
    }

    fn known_folder(id: &GUID) -> Result<PathBuf, String> {
        let path = unsafe { SHGetKnownFolderPath(id, KF_FLAG_DONT_VERIFY, None) }
            .map_err(|error| error.to_string())?;
        take_shell_string(path)
            .map(PathBuf::from)
            .ok_or_else(|| "Windows вернул пустой путь к каталогу ярлыков.".into())
    }

    fn scan(dir: &Path, match_name: bool) -> io::Result<Option<String>> {
        let entries = match fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        for entry in entries {
            let entry = entry?;
            let path = entry.path();
            if match_name
                && !path
                    .file_stem()
                    .is_some_and(|name| name.eq_ignore_ascii_case(BRAWL_STARS.title))
            {
                continue;
            }
            if entry.file_type()?.is_file()
                && let Some(uri) = shortcut(&path)
            {
                return Ok(Some(uri));
            }
        }
        Ok(None)
    }

    fn find_game() -> Result<Option<String>, String> {
        let _apartment = Apartment::enter()?;
        let mut first_error = None;
        for (id, programs) in [
            (FOLDERID_Programs, true),
            (FOLDERID_CommonPrograms, true),
            (FOLDERID_Desktop, false),
            (FOLDERID_PublicDesktop, false),
        ] {
            let found = known_folder(&id).and_then(|dir| {
                if programs
                    && let Some(uri) =
                        scan(&dir.join("Google Play Games"), false).map_err(|e| e.to_string())?
                {
                    return Ok(Some(uri));
                }
                scan(&dir, true).map_err(|e| e.to_string())
            });
            match found {
                Ok(Some(uri)) => return Ok(Some(uri)),
                Err(error) if first_error.is_none() => first_error = Some(error),
                _ => {}
            }
        }
        if let Some(error) = first_error {
            return Err(format!(
                "Не удалось проверить каталоги ярлыков Windows: {error}"
            ));
        }
        Ok(None)
    }

    #[cfg(test)]
    #[test]
    fn reads_validated_argument_from_windows_shell_link() {
        let _apartment = Apartment::enter().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("game.lnk");
        let uri = "googleplaygames://launch/?id=com.supercell.brawlstars&lid=1&pid=1";
        unsafe {
            let link: IShellLinkW =
                CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).unwrap();
            // No executable is started. The command target is ignored by read_link().
            link.SetPath(&HSTRING::from(std::env::current_exe().unwrap().as_os_str()))
                .unwrap();
            let file: IPersistFile = link.cast().unwrap();
            for (args, expected) in [
                (format!("\"{uri}\""), Some(uri.to_owned())),
                (format!("{uri} --other"), None),
            ] {
                link.SetArguments(&HSTRING::from(args)).unwrap();
                file.Save(&HSTRING::from(path.as_os_str()), true).unwrap();
                assert_eq!(shortcut(&path), expected);
            }
        }
    }

    pub fn game_shortcut_available() -> Result<bool, String> {
        Ok(find_game()?.is_some())
    }

    pub fn launch_game() -> Result<(), String> {
        windows_store()?.require_client()?;
        let uri = find_game()?
            .ok_or("Поддерживаемый ярлык Brawl Stars из Google Play Games не найден.")?;
        open(&uri)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXAMPLE: &str = "googleplaygames://launch/?pid=2&id=com.supercell.brawlstars";

    #[test]
    fn routes_the_windows_store_by_services_presence() {
        let client = WindowsStore::for_services(true);
        let download = WindowsStore::for_services(false);
        let details = client.address();
        assert_eq!(
            details,
            "googleplaygames://deeplink/details?id=com.supercell.brawlstars"
        );
        assert_eq!(game_uri(&details), None);
        assert_eq!(
            download.address(),
            "https://play.google.com/googleplaygames"
        );
        assert!(client.require_client().is_ok());
        assert!(download.require_client().is_err());
    }

    #[test]
    fn accepts_complete_client_uri_from_shortcut() {
        assert_eq!(game_uri(EXAMPLE), Some(EXAMPLE));
        let uri = "googleplaygames://launch/?id=com.supercell.brawlstars&lid=1&pid=1";
        assert_eq!(game_uri(uri), Some(uri));
    }

    #[test]
    fn rejects_other_targets_arguments_and_ambiguous_queries() {
        for bad in [
            "https://launch/?pid=2&id=com.supercell.brawlstars".to_owned(),
            EXAMPLE.replace("launch/", "launch.example/"),
            EXAMPLE.replace("brawlstars", "brawlstars.modified"),
            EXAMPLE.replace("pid=2", "pid=two"),
            EXAMPLE.replace("pid=2&", ""),
            format!("{EXAMPLE}&pid=2"),
            format!("{EXAMPLE}&id=com.supercell.brawlstars"),
            format!("{EXAMPLE}&lid=1&lid=1"),
            format!("{EXAMPLE}#extra"),
            format!("{EXAMPLE}&arg=run"),
            format!("{EXAMPLE}\0other"),
        ] {
            assert_eq!(game_uri(&bad), None, "{bad:?}");
        }
    }

    #[test]
    fn reads_url_in_its_section_in_utf8_and_utf16() {
        let ini = format!("[Ignored]\r\nURL=other\r\n[InternetShortcut]\r\nURL={EXAMPLE}\r\n");
        let wide: Vec<_> = [0xff, 0xfe]
            .into_iter()
            .chain(ini.encode_utf16().flat_map(u16::to_le_bytes))
            .collect();
        for bytes in [ini.as_bytes(), &wide] {
            assert_eq!(internet_shortcut(bytes).as_deref(), Some(EXAMPLE));
        }
        assert_eq!(
            internet_shortcut(format!("{ini}URL={EXAMPLE}").as_bytes()),
            None
        );
        assert_eq!(
            internet_shortcut(format!("[Other]\nURL={EXAMPLE}").as_bytes()),
            None
        );
        assert_eq!(internet_shortcut(b"\xff\xfe\xff"), None);
    }
}
