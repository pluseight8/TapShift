//! Hand off to the user's desktop. A successful handoff is not a game-start event.
use crate::game::BRAWL_STARS;
#[cfg(any(windows, test))]
use std::{
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
};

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
pub use win::{game_shortcut_available, launch_game, open_play, windows_report, windows_store};

#[cfg(any(windows, test))]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum WindowsStore {
    Client,
    Download,
}

#[cfg(any(windows, test))]
impl WindowsStore {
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
                "Установите или восстановите Google Play Игры для ПК через раздел Google Play или команду tapshift store."
                    .into(),
            ),
        }
    }

    #[cfg(windows)]
    pub fn open(self) -> Result<&'static str, String> {
        // The last UI inspection may predate a client repair or uninstall.
        let route = match self {
            Self::Client => win::windows_store()?,
            Self::Download => Self::Download,
        };
        win::open(&route.address())?;
        Ok(match route {
            Self::Client => {
                "Windows приняла запрос на открытие карточки Brawl Stars. Если карточка не открылась, найдите игру в клиенте Google Play Игры для ПК."
            }
            Self::Download => "Запрос на открытие официальной страницы загрузки передан браузеру.",
        })
    }
}

#[cfg(any(windows, test))]
#[derive(Clone, Copy)]
enum WindowsClient {
    Ready,
    MissingServices,
    MissingProtocol,
}

#[cfg(any(windows, test))]
impl WindowsClient {
    fn from_checks(services: bool, protocol: bool) -> Self {
        match (services, protocol) {
            (false, _) => Self::MissingServices,
            (true, false) => Self::MissingProtocol,
            (true, true) => Self::Ready,
        }
    }

    fn store(self) -> WindowsStore {
        match self {
            Self::Ready => WindowsStore::Client,
            Self::MissingServices | Self::MissingProtocol => WindowsStore::Download,
        }
    }

    fn require_launch(self) -> Result<(), String> {
        match self {
            Self::Ready => Ok(()),
            Self::MissingServices => Err(
                "Службы Google Play Игр для ПК не найдены. Откройте раздел Google Play или выполните tapshift store для установки."
                    .into(),
            ),
            Self::MissingProtocol => Err(
                "Службы Google Play Игр для ПК найдены. Windows не нашла обработчик googleplaygames. Откройте раздел Google Play или выполните tapshift store и восстановите клиент через официальный установщик."
                    .into(),
            ),
        }
    }
}

#[cfg(any(windows, test))]
fn format_windows_report(
    services: Result<bool, String>,
    protocol: Result<bool, String>,
    shortcut: Result<bool, String>,
) -> String {
    let status = |checked| match checked {
        Ok(true) => "есть",
        Ok(false) => "отсутствует",
        Err(_) => "не удалось проверить",
    };
    format!(
        "Запись о службах Google Play Игр для ПК: {}\nОбработчик googleplaygames: {}\nПроверенный ярлык Brawl Stars: {}",
        status(services),
        status(protocol),
        status(shortcut)
    )
}

#[cfg(any(windows, test))]
const GAME_SCHEME: &str = "googleplaygames://launch/?";

#[cfg(any(windows, test))]
fn game_parameters(text: &str) -> Option<(&str, Option<&str>)> {
    let query = text.strip_prefix(GAME_SCHEME)?;
    let (mut game, mut player, mut library) = (false, None, None);
    for field in query.split('&') {
        let (key, value) = field.split_once('=')?;
        let numeric =
            !value.is_empty() && value.len() <= 10 && value.bytes().all(|c| c.is_ascii_digit());
        match key {
            "id" if !game && value == BRAWL_STARS.package => game = true,
            "pid" if player.is_none() && numeric => player = Some(value),
            "lid" if library.is_none() && numeric => library = Some(value),
            _ => return None,
        }
    }
    game.then_some((player?, library))
}

#[cfg(any(windows, test))]
fn game_uri(text: &str) -> Option<&str> {
    game_parameters(text).map(|_| text)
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

#[cfg(any(windows, test))]
fn game_argument(args: &str) -> Option<String> {
    let arg = args
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(args);
    game_uri(arg).map(str::to_owned)
}

// MS-SHLLINK §§2.1–2.4. For unrelated filenames, read just the stored
// arguments as data. Never ask Shell to load the file or resolve a target.
#[cfg(any(windows, test))]
fn link_argument(mut file: impl Read + io::Seek) -> Option<String> {
    fn read<const N: usize>(file: &mut impl Read) -> Option<[u8; N]> {
        let mut bytes = [0; N];
        file.read_exact(&mut bytes).ok()?;
        Some(bytes)
    }

    const HEADER: usize = 0x4c;
    const CLSID: [u8; 16] = [1, 0x14, 2, 0, 0, 0, 0, 0, 0xc0, 0, 0, 0, 0, 0, 0, 0x46];
    let header = read::<HEADER>(&mut file)?;
    if header[..4] != (HEADER as u32).to_le_bytes() || header[4..20] != CLSID {
        return None;
    }
    // All the flags governing the sections up to the arguments are in byte 0.
    let flags = header[20];
    if flags & 0x20 == 0 {
        return None;
    }
    if flags & 0x01 != 0 {
        let size = u16::from_le_bytes(read(&mut file)?);
        file.seek_relative(i64::from(size)).ok()?;
    }
    if flags & 0x02 != 0 {
        // LinkInfoSize includes itself, unlike IDListSize.
        let size = u32::from_le_bytes(read(&mut file)?);
        if !(0x1c..=65536).contains(&size) {
            return None;
        }
        file.seek_relative(i64::from(size) - 4).ok()?;
    }
    let unicode = flags & 0x80 != 0;
    let width = if unicode { 2 } else { 1 };
    // Seek past description, relative path and working directory.
    for field in [0x04, 0x08, 0x10] {
        if flags & field != 0 {
            let count = u16::from_le_bytes(read(&mut file)?);
            file.seek_relative(i64::from(count) * width).ok()?;
        }
    }
    let count = usize::from(u16::from_le_bytes(read(&mut file)?));
    if count > 256 {
        return None;
    }
    // A supported URI is ASCII. Stop on any unrelated argument prefix.
    let mut args = String::with_capacity(count);
    for _ in 0..count {
        let [ch] = read(&mut file)?;
        if !ch.is_ascii() || (unicode && read::<1>(&mut file)? != [0]) {
            return None;
        }
        args.push(char::from(ch));
        let prefix = args.strip_prefix('"').unwrap_or(&args);
        if prefix.len() <= GAME_SCHEME.len() && !GAME_SCHEME.starts_with(prefix) {
            return None;
        }
    }
    game_argument(&args)
}

#[cfg(any(windows, test))]
fn shortcut(path: &Path, allow_shell: bool) -> Option<String> {
    let extension = path.extension()?.to_str()?;
    let link = extension.eq_ignore_ascii_case("lnk");
    if link {
        if allow_shell {
            #[cfg(windows)]
            return win::read_link(path);
        }
        let file = File::open(path).ok()?;
        if file.metadata().ok()?.len() > 65536 {
            return None;
        }
        return link_argument(io::BufReader::with_capacity(256, file));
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

#[cfg(any(windows, test))]
#[derive(Default)]
struct Shortcuts {
    named: Vec<(PathBuf, bool)>,
    renamed: Vec<(PathBuf, bool)>,
    first_error: Option<String>,
}

#[cfg(any(windows, test))]
impl Shortcuts {
    fn scan(&mut self, dir: &Path, vendor_dir: bool) {
        if let Err(error) = self.collect(dir, vendor_dir) {
            self.first_error.get_or_insert_with(|| error.to_string());
        }
    }

    fn collect(&mut self, dir: &Path, vendor_dir: bool) -> io::Result<()> {
        let entries = match fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
        for entry in entries {
            let entry = entry?;
            let path = entry.path();
            let named = path
                .file_stem()
                .is_some_and(|name| name.eq_ignore_ascii_case(BRAWL_STARS.title));
            // Outside the client's directory, never load unrelated Shell links via COM.
            if path.extension().is_some_and(|ext| {
                ext.eq_ignore_ascii_case("url") || ext.eq_ignore_ascii_case("lnk")
            }) && entry.file_type()?.is_file()
            {
                #[cfg(windows)]
                if !named && !vendor_dir {
                    use std::os::windows::fs::MetadataExt;
                    // Do not hydrate cloud placeholders while discovering renamed links.
                    const OFFLINE_OR_RECALL: u32 = 0x1000 | 0x40000 | 0x400000;
                    if entry.metadata()?.file_attributes() & OFFLINE_OR_RECALL != 0 {
                        continue;
                    }
                }
                if named {
                    self.named.push((path, true));
                } else {
                    self.renamed.push((path, vendor_dir));
                }
            }
        }
        Ok(())
    }

    fn resolve(self) -> Result<Option<String>, String> {
        // Resolve across all user and shared folders before considering renamed links.
        if let Some(uri) = unique_game(self.named, "Оставьте один ярлык с именем «Brawl Stars».")?
        {
            return Ok(Some(uri));
        }
        if let Some(error) = self.first_error {
            return Err(format!(
                "Не удалось проверить каталоги ярлыков Windows: {error}"
            ));
        }
        unique_game(self.renamed, "Назовите нужный ярлык «Brawl Stars».")
    }
}

#[cfg(any(windows, test))]
fn unique_game(paths: Vec<(PathBuf, bool)>, hint: &str) -> Result<Option<String>, String> {
    let mut urls = paths
        .into_iter()
        .filter_map(|(path, shell)| shortcut(&path, shell));
    let Some(first) = urls.next() else {
        return Ok(None);
    };
    let target = game_parameters(&first);
    if urls.any(|url| game_parameters(&url) != target) {
        return Err(format!("Найдены разные ярлыки Brawl Stars. {hint}"));
    }
    Ok(Some(first))
}

#[cfg(windows)]
mod win {
    use super::{
        BRAWL_STARS, Shortcuts, WindowsClient, WindowsStore, format_windows_report, game_uri,
    };
    use std::{
        ffi::OsString,
        io,
        os::windows::ffi::OsStringExt,
        path::{Path, PathBuf},
    };
    use windows::{
        Win32::{
            Foundation::{
                ERROR_FILE_NOT_FOUND, ERROR_NO_ASSOCIATION, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS,
                RPC_E_CHANGED_MODE, S_FALSE,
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
        core::{GUID, HRESULT, HSTRING, Interface, PCWSTR, PWSTR, w},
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

    fn services_installed() -> Result<bool, String> {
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
                    return Ok(true);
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
        Ok(false)
    }

    fn protocol_registered(scheme: PCWSTR) -> Result<bool, String> {
        // For a size-only request, S_FALSE with space for a nonempty string
        // confirms Shell resolved the verb without retrieving the executable.
        let mut length = 0;
        let result = unsafe {
            AssocQueryStringW(
                ASSOCF_IS_PROTOCOL | ASSOCF_INIT_IGNOREUNKNOWN | ASSOCF_NOFIXUPS,
                ASSOCSTR_EXECUTABLE,
                scheme,
                w!("open"),
                None,
                &mut length,
            )
        };
        if result == S_FALSE {
            return Ok(length > 1);
        }
        if [
            ERROR_NO_ASSOCIATION,
            ERROR_FILE_NOT_FOUND,
            ERROR_PATH_NOT_FOUND,
        ]
        .into_iter()
        .any(|error| result == HRESULT::from_win32(error.0))
        {
            return Ok(false);
        }
        Err(format!(
            "Не удалось проверить обработчик googleplaygames ({result})."
        ))
    }

    fn client() -> Result<WindowsClient, String> {
        let services = services_installed()?;
        let protocol = services && protocol_registered(w!("googleplaygames"))?;
        Ok(WindowsClient::from_checks(services, protocol))
    }

    pub fn windows_store() -> Result<WindowsStore, String> {
        client().map(WindowsClient::store)
    }

    pub(super) fn read_link(path: &Path) -> Option<String> {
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
                if let Some(uri) = super::game_argument(&args) {
                    return Some(uri);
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

    fn known_folder(id: &GUID) -> Result<PathBuf, String> {
        let path = unsafe { SHGetKnownFolderPath(id, KF_FLAG_DONT_VERIFY, None) }
            .map_err(|error| error.to_string())?;
        take_shell_string(path)
            .map(PathBuf::from)
            .ok_or_else(|| "Windows вернул пустой путь к каталогу ярлыков.".into())
    }

    fn find_game() -> Result<Option<String>, String> {
        let _apartment = Apartment::enter()?;
        let mut shortcuts = Shortcuts::default();
        for (id, programs) in [
            (FOLDERID_Programs, true),
            (FOLDERID_CommonPrograms, true),
            (FOLDERID_Desktop, false),
            (FOLDERID_PublicDesktop, false),
        ] {
            match known_folder(&id) {
                Ok(dir) => {
                    if programs {
                        shortcuts.scan(&dir.join("Google Play Games"), true);
                    }
                    shortcuts.scan(&dir, false);
                }
                Err(error) => {
                    shortcuts.first_error.get_or_insert(error);
                }
            }
        }
        shortcuts.resolve()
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
                let mut root = Shortcuts::default();
                root.scan(temp.path(), false);
                assert_eq!(root.resolve().unwrap(), expected);
                let mut vendor = Shortcuts::default();
                vendor.scan(temp.path(), true);
                assert_eq!(vendor.resolve().unwrap(), expected);
            }
        }
    }

    pub fn game_shortcut_available() -> Result<bool, String> {
        Ok(find_game()?.is_some())
    }

    pub fn windows_report() -> String {
        format_windows_report(
            services_installed(),
            protocol_registered(w!("googleplaygames")),
            game_shortcut_available(),
        )
    }

    pub fn launch_game() -> Result<(), String> {
        client()?.require_launch()?;
        let uri = find_game()?
            .ok_or("Поддерживаемый ярлык Brawl Stars из Google Play Games не найден.")?;
        open(&uri)
    }

    #[cfg(test)]
    #[test]
    fn resolves_an_unregistered_protocol_without_opening_it() {
        assert_eq!(
            protocol_registered(w!("tapshift-unregistered-protocol-712d89d4")),
            Ok(false)
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXAMPLE: &str = "googleplaygames://launch/?pid=2&id=com.supercell.brawlstars";

    #[test]
    fn renamed_links_only_accept_a_complete_game_argument() {
        fn sample(unicode: bool, arg: &str) -> Vec<u8> {
            let mut bytes = vec![0; 76];
            bytes[0] = 76;
            bytes[4..8].copy_from_slice(&0x21401u32.to_le_bytes());
            bytes[12] = 0xc0;
            bytes[19] = 0x46;
            bytes[20] = if unicode { 0xbf } else { 0x3f };
            bytes.extend([2, 0, 0, 0]); // ID list containing only its terminator
            bytes.extend(28u32.to_le_bytes());
            bytes.extend(28u32.to_le_bytes());
            bytes.extend([0; 20]);
            for value in [EXAMPLE, "game.exe", ".", arg] {
                bytes.extend((value.len() as u16).to_le_bytes());
                if unicode {
                    bytes.extend(value.encode_utf16().flat_map(u16::to_le_bytes));
                } else {
                    bytes.extend_from_slice(value.as_bytes());
                }
            }
            bytes
        }

        let parse = |bytes: &[u8]| link_argument(io::Cursor::new(bytes));
        for unicode in [true, false] {
            let mut bytes = sample(unicode, &format!("\"{EXAMPLE}\""));
            assert_eq!(parse(&bytes).as_deref(), Some(EXAMPLE));
            for len in 0..bytes.len() {
                assert!(parse(&bytes[..len]).is_none());
            }
            for invalid in [
                String::new(),
                format!("{EXAMPLE} --other"),
                format!("{EXAMPLE}\0"),
                EXAMPLE.replace("brawlstars", "other"),
                format!("cmd {EXAMPLE}"),
            ] {
                assert!(parse(&sample(unicode, &invalid)).is_none());
            }
            for (offset, bad) in [(0, 0), (12, 0), (20, 0), (76, 255), (80, 3), (83, 255)] {
                let saved = std::mem::replace(&mut bytes[offset], bad);
                assert!(parse(&bytes).is_none());
                bytes[offset] = saved;
            }
        }
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let discover = || {
            let mut shortcuts = Shortcuts::default();
            shortcuts.scan(dir, false);
            shortcuts.resolve()
        };
        fs::write(dir.join("Игра (1).LNK"), sample(true, EXAMPLE)).unwrap();
        assert_eq!(discover().unwrap().as_deref(), Some(EXAMPLE));
        let other = EXAMPLE.replace("pid=2", "pid=3");
        fs::write(dir.join("Copy.lnk"), sample(false, &other)).unwrap();
        assert!(discover().is_err());
        fs::write(
            dir.join("Brawl Stars.url"),
            format!("[InternetShortcut]\nURL={other}"),
        )
        .unwrap();
        assert_eq!(discover().unwrap(), Some(other));
    }

    #[test]
    fn renamed_internet_shortcuts_require_one_unambiguous_game_target() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let first = "googleplaygames://launch/?id=com.supercell.brawlstars&pid=1";
        let other = "googleplaygames://launch/?id=com.supercell.brawlstars&pid=2";
        let write_url = |name, uri: &str| {
            fs::write(
                dir.join(name),
                format!("[InternetShortcut]\r\nURL={uri}\r\n"),
            )
            .unwrap();
        };
        let discover = || {
            let mut shortcuts = Shortcuts::default();
            shortcuts.scan(dir, false);
            shortcuts.resolve()
        };
        write_url("another game.url", &first.replace("brawlstars", "other"));
        write_url("oversized.url", &format!("{other}\n{}", " ".repeat(65536)));
        write_url("Игра (1).URL", first);
        assert_eq!(discover().unwrap().as_deref(), Some(first));
        write_url(
            "duplicate.url",
            "googleplaygames://launch/?pid=1&id=com.supercell.brawlstars",
        );
        let duplicate = discover().unwrap().unwrap();
        assert_eq!(game_parameters(&duplicate), game_parameters(first));
        write_url("alternate.url", other);
        assert!(discover().is_err());
        write_url("Brawl Stars.url", other);
        assert_eq!(discover().unwrap().as_deref(), Some(other));
    }

    #[test]
    fn shortcut_selection_does_not_depend_on_folder_order() {
        let temp = tempfile::tempdir().unwrap();
        let vendor = temp.path().join("Google Play Games");
        let desktop = temp.path().join("Desktop");
        fs::create_dir(&vendor).unwrap();
        fs::create_dir(&desktop).unwrap();
        let write_url = |dir: &Path, name: &str, uri: &str| {
            fs::write(dir.join(name), format!("[InternetShortcut]\nURL={uri}\n")).unwrap();
        };
        let discover = |vendor_first: bool| {
            let mut shortcuts = Shortcuts::default();
            if vendor_first {
                shortcuts.scan(&vendor, true);
            }
            shortcuts.scan(&desktop, false);
            if !vendor_first {
                shortcuts.scan(&vendor, true);
            }
            shortcuts.resolve()
        };
        let first = format!("{EXAMPLE}&lid=1");
        let other = format!("{EXAMPLE}&lid=2");
        write_url(&vendor, "old.url", &first);
        write_url(&desktop, "Brawl Stars.url", &WindowsStore::Client.address());
        assert_eq!(discover(false).unwrap().as_deref(), Some(first.as_str()));
        write_url(&vendor, "another.url", &other);
        assert!(discover(true).is_err());
        write_url(&desktop, "Brawl Stars.url", &other);
        for vendor_first in [true, false] {
            assert_eq!(discover(vendor_first).unwrap(), Some(other.clone()));
        }
        write_url(&vendor, "BRAWL STARS.URL", &first);
        assert!(discover(true).is_err());
        assert!(discover(false).is_err());
        let reordered = "googleplaygames://launch/?lid=2&id=com.supercell.brawlstars&pid=2";
        write_url(&vendor, "BRAWL STARS.URL", reordered);
        assert_eq!(discover(true).unwrap().as_deref(), Some(reordered));
        assert_eq!(discover(false).unwrap(), Some(other));
    }

    #[test]
    fn needs_both_services_and_protocol_for_windows_store_and_launch() {
        let client = WindowsClient::from_checks(true, true);
        let missing_services = WindowsClient::from_checks(false, true);
        let missing_protocol = WindowsClient::from_checks(true, false);
        let details = client.store().address();
        assert_eq!(
            details,
            "googleplaygames://deeplink/details?id=com.supercell.brawlstars"
        );
        assert_eq!(game_uri(&details), None);
        for unavailable in [missing_services, missing_protocol] {
            assert_eq!(
                unavailable.store().address(),
                "https://play.google.com/googleplaygames"
            );
            assert!(unavailable.store().require_client().is_err());
        }
        assert!(client.require_launch().is_ok());
        assert!(
            missing_services
                .require_launch()
                .unwrap_err()
                .contains("Службы Google Play Игр для ПК не найдены")
        );
        assert!(
            missing_protocol
                .require_launch()
                .unwrap_err()
                .contains("Windows не нашла обработчик googleplaygames")
        );
    }

    #[test]
    fn windows_report_keeps_the_three_local_checks_independent() {
        assert_eq!(
            format_windows_report(Ok(false), Err("private path".into()), Ok(true)),
            "Запись о службах Google Play Игр для ПК: отсутствует\nОбработчик googleplaygames: не удалось проверить\nПроверенный ярлык Brawl Stars: есть"
        );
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
