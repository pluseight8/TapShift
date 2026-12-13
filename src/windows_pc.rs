//! Windows uses Google's own client and its controls. An accepted URI
//! only proves the handoff to Windows. Availability is decided in Play.
mod publisher;
use crate::{Destination, play_link::Launch};
use anyhow::{Context, Result, bail, ensure};
use std::{
    ffi::OsString,
    fs::{self, File},
    io::Read,
    os::windows::{ffi::OsStringExt, fs::MetadataExt},
    path::{Path, PathBuf},
};
use windows::{
    Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, HINSTANCE},
        System::{
            Com::{
                CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
                CoTaskMemFree, CoUninitialize, IPersistFile, STGM_READ,
            },
            LibraryLoader::GetModuleHandleW,
            Registry::{
                HKEY, HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE, KEY_WOW64_32KEY, KEY_WOW64_64KEY,
                RegCloseKey, RegOpenKeyExW,
            },
        },
        UI::{
            Controls::{
                TASKDIALOG_BUTTON, TASKDIALOGCONFIG, TASKDIALOGCONFIG_0,
                TDF_ALLOW_DIALOG_CANCELLATION, TDF_USE_COMMAND_LINKS, TaskDialogIndirect,
            },
            Shell::{
                ASSOCF_IS_PROTOCOL, ASSOCSTR_EXECUTABLE, AssocQueryStringW,
                FOLDERID_CommonPrograms, FOLDERID_Desktop, FOLDERID_Programs,
                FOLDERID_PublicDesktop, IShellLinkW, KF_FLAG_DONT_VERIFY, SHGetKnownFolderPath,
                ShellExecuteW, ShellLink,
            },
            WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW, SW_SHOWNORMAL},
        },
    },
    core::{GUID, HSTRING, Interface, PCWSTR, PWSTR, w},
};

const DETAILS: &str = "googleplaygames://deeplink/details?id=com.supercell.brawlstars";
const DOWNLOAD: &str = "https://play.google.com/googleplaygames";

struct Com;
impl Com {
    fn enter() -> Result<Self> {
        // SAFETY: this is the main thread. S_OK and S_FALSE both require
        // exactly one matching CoUninitialize before the thread exits.
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()? };
        Ok(Self)
    }
}
impl Drop for Com {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

fn installed() -> Result<bool> {
    let mut found = false;
    for view in [KEY_WOW64_64KEY, KEY_WOW64_32KEY] {
        let mut key = HKEY::default();
        // SAFETY: static, NUL-terminated subkey and a writable handle slot.
        let result = unsafe {
            RegOpenKeyExW(
                HKEY_LOCAL_MACHINE,
                w!(r"SOFTWARE\Google\Play Games Services"),
                None,
                KEY_QUERY_VALUE | view,
                &mut key,
            )
        };
        if result.is_ok() {
            unsafe { RegCloseKey(key).ok()? };
            found = true;
            break;
        }
        if result != ERROR_FILE_NOT_FOUND && result != ERROR_PATH_NOT_FOUND {
            bail!("Windows не смогла проверить установку Google Play Игр.");
        }
    }
    if !found {
        return Ok(false);
    }
    Ok(handler().is_some_and(|path| path.is_file()))
}

fn handler() -> Option<PathBuf> {
    let mut buf = vec![0u16; 32768];
    let mut size = buf.len() as u32;
    // SAFETY: the length is a count of UTF-16 code units including the terminator.
    let result = unsafe {
        AssocQueryStringW(
            ASSOCF_IS_PROTOCOL,
            ASSOCSTR_EXECUTABLE,
            w!("googleplaygames"),
            w!("open"),
            Some(PWSTR(buf.as_mut_ptr())),
            &mut size,
        )
    };
    let end = buf.iter().position(|&n| n == 0)?;
    let handler = PathBuf::from(OsString::from_wide(&buf[..end]));
    (result.is_ok() && size as usize <= buf.len() && publisher::local(&handler)).then_some(handler)
}

fn folder(id: &GUID) -> Option<PathBuf> {
    // SAFETY: SHGetKnownFolderPath allocates a terminated string on success.
    // Copy it before freeing the original COM task allocation.
    unsafe {
        let path = SHGetKnownFolderPath(id, KF_FLAG_DONT_VERIFY, None).ok()?;
        let copy = OsString::from_wide(path.as_wide());
        CoTaskMemFree(Some(path.as_ptr().cast()));
        Some(PathBuf::from(copy))
    }
}

fn stored_argument(path: &Path) -> Option<Launch> {
    // SAFETY: COM is initialized on the caller thread and the link is
    // loaded read-only. Do not Resolve the shortcut or invoke its target.
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        let file: IPersistFile = link.cast().ok()?;
        file.Load(&HSTRING::from(path.as_os_str()), STGM_READ)
            .ok()?;
        let mut args = vec![0u16; 32768];
        link.GetArguments(&mut args).ok()?;
        let end = args.iter().position(|&c| c == 0)?;
        Launch::from_argument(&String::from_utf16(&args[..end]).ok()?)
    }
}

fn read_target(path: &Path, shortcut: bool) -> Option<Launch> {
    let meta = fs::symlink_metadata(path).ok()?;
    // Skip cloud placeholders, reparse points, folders and oversized links.
    if !meta.is_file() || meta.file_attributes() & (0x400 | 0x1000) != 0 || meta.len() > 64 * 1024 {
        return None;
    }
    if shortcut {
        stored_argument(path)
    } else {
        let mut bytes = Vec::new();
        File::open(path)
            .ok()?
            .take(16385)
            .read_to_end(&mut bytes)
            .ok()?;
        Launch::from_internet_shortcut(&bytes)
    }
}

fn game() -> Result<String> {
    let mut existing = None;
    for (id, programs) in [
        (FOLDERID_Programs, true),
        (FOLDERID_CommonPrograms, true),
        (FOLDERID_Desktop, false),
        (FOLDERID_PublicDesktop, false),
    ] {
        let Some(dir) = folder(&id) else { continue };
        let child = programs.then(|| dir.join("Google Play Games"));
        for base in [Some(dir), child].into_iter().flatten() {
            for (file, shortcut) in [("Brawl Stars.url", false), ("Brawl Stars.lnk", true)] {
                if let Some(target) = read_target(&base.join(file), shortcut) {
                    ensure!(
                        existing.as_ref().is_none_or(|other| other == &target),
                        "Найдено несколько профилей запуска. Выберите игру в приложении Google Play Игры."
                    );
                    existing = Some(target);
                }
            }
        }
    }
    Ok(existing.context("Ярлык Brawl Stars от Google Play Игр не найден. Проверьте доступность и установку игры в клиенте Google.")?.uri())
}

fn handoff(target: Destination, client: bool) -> Result<()> {
    let uri = match (target, client) {
        (Destination::Play, true) => DETAILS.to_owned(),
        (Destination::Play, false) => DOWNLOAD.to_owned(),
        (Destination::Game, false) => bail!("Сначала установите Google Play Игры для ПК."),
        (Destination::Game, true) => game()?,
    };
    // The association can change while the dialog is open. Verify the
    // current handler and keep that image open through the shell handoff.
    let _image = if client {
        let path = handler().context("Проверьте установку Google Play Игр.")?;
        let file = publisher::google(&path)?;
        ensure!(
            handler().as_ref() == Some(&path),
            "Обработчик Google Play Игр изменился."
        );
        Some(file)
    } else {
        None
    };
    let address = HSTRING::from(uri);
    // SAFETY: a fixed address or a rebuilt game URI, no command interpreter,
    // shell arguments, arbitrary scheme or shortcut execution.
    let result = unsafe { ShellExecuteW(None, w!("open"), &address, None, None, SW_SHOWNORMAL) };
    ensure!(
        result.0 as isize > 32,
        "Windows не приняла запрос. Проверьте установку Google Play Игр."
    );
    Ok(())
}

fn choose(client: bool) -> Result<Option<Destination>> {
    let buttons = [
        TASKDIALOG_BUTTON {
            nButtonID: 110,
            pszButtonText: if client {
                w!("Google Play\nОткрыть страницу Brawl Stars в приложении Google")
            } else {
                w!("Google Play\nЗагрузить официальный клиент Google Play Игр для ПК")
            },
        },
        TASKDIALOG_BUTTON {
            nButtonID: 111,
            pszButtonText: w!("Brawl Stars\nЗапустить установленную игру через Google Play Игры"),
        },
    ];
    // SAFETY: all strings and the two button records remain alive until
    // this synchronous modal call returns. Icon 101 is in tapshift.rc.
    let mut result = 0;
    unsafe {
        let config = TASKDIALOGCONFIG {
            cbSize: size_of::<TASKDIALOGCONFIG>() as u32,
            hInstance: HINSTANCE(GetModuleHandleW(None)?.0),
            dwFlags: TDF_USE_COMMAND_LINKS | TDF_ALLOW_DIALOG_CANCELLATION,
            pszWindowTitle: w!("TapShift"),
            pszMainInstruction: w!("TapShift"),
            pszContent: w!("Same game. New platform."),
            Anonymous1: TASKDIALOGCONFIG_0 {
                pszMainIcon: PCWSTR(101usize as *const u16),
            },
            cButtons: buttons.len() as u32,
            pButtons: buttons.as_ptr(),
            pszFooter: w!("Доступность игры и вариантов управления зависит от клиента Google."),
            ..Default::default()
        };
        TaskDialogIndirect(&config, Some(&mut result), None, None)?;
    }
    Ok(match result {
        110 => Some(Destination::Play),
        111 => Some(Destination::Game),
        _ => None,
    })
}

pub fn run(args: &[&str]) -> Result<()> {
    let _apartment = Com::enter()?;
    let client = installed()?;
    let target = match args {
        [] => choose(client)?,
        ["store"] => Some(Destination::Play),
        ["launch"] => Some(Destination::Game),
        ["status"] => {
            println!(
                "{}",
                if client {
                    "Клиент Google Play Игр зарегистрирован. Подпись проверяется перед открытием."
                } else {
                    "Клиент Google Play Игр не найден."
                }
            );
            None
        }
        _ => bail!("Используйте tapshift --help."),
    };
    if let Some(target) = target {
        handoff(target, client)?;
    }
    Ok(())
}

pub fn alert(error: &anyhow::Error) {
    // SAFETY: title and message are valid strings throughout this call.
    unsafe {
        MessageBoxW(
            None,
            &HSTRING::from(error.to_string()),
            w!("TapShift"),
            MB_ICONERROR | MB_OK,
        );
    }
}
