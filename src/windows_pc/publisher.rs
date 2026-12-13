//! Verify the executable associated with Google's protocol at the time
//! of an explicit launch. Status queries never load a trust provider.
use anyhow::{Context, Result, ensure};
use std::{
    fs::{self, File},
    os::windows::{
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::{Component, Path, Prefix},
};
use windows::{
    Win32::{
        Foundation::{HANDLE, HWND, INVALID_HANDLE_VALUE},
        Security::{
            Cryptography::{CERT_NAME_ATTR_TYPE, CertGetNameStringW, szOID_ORGANIZATION_NAME},
            WinTrust::{
                WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_DATA, WINTRUST_DATA_0,
                WINTRUST_FILE_INFO, WTD_CHOICE_FILE, WTD_DISABLE_MD2_MD4,
                WTD_REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT, WTD_REVOKE_WHOLECHAIN,
                WTD_STATEACTION_CLOSE, WTD_STATEACTION_VERIFY, WTD_UI_NONE,
                WTHelperGetProvCertFromChain, WTHelperGetProvSignerFromChain,
                WTHelperProvDataFromStateData, WinVerifyTrust,
            },
        },
    },
    core::{HSTRING, PCWSTR},
};

const FAILED: &str = "Windows не подтвердила подпись Google у обработчика ссылки. Проверьте подключение и установку Google Play Игр.";

pub(super) fn local(path: &Path) -> bool {
    path.is_absolute()
        && matches!(path.components().next(), Some(Component::Prefix(p))
            if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
        && path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
}

pub(super) fn google(path: &Path) -> Result<File> {
    ensure!(local(path), FAILED);
    let meta = fs::symlink_metadata(path).context(FAILED)?;
    ensure!(
        meta.is_file() && meta.file_attributes() & (0x400 | 0x1000) == 0,
        FAILED
    );
    // FILE_SHARE_READ. Keep the executable open without write or delete sharing.
    let file = File::options()
        .read(true)
        .share_mode(1)
        .open(path)
        .context(FAILED)?;
    ensure!(trusted_publisher(path, &file), FAILED);
    Ok(file)
}

fn trusted_publisher(path: &Path, image: &File) -> bool {
    let path = HSTRING::from(path.as_os_str());
    let mut info = WINTRUST_FILE_INFO {
        cbStruct: size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: PCWSTR(path.as_ptr()),
        hFile: HANDLE(image.as_raw_handle()),
        ..Default::default()
    };
    let mut data = WINTRUST_DATA {
        cbStruct: size_of::<WINTRUST_DATA>() as u32,
        dwUIChoice: WTD_UI_NONE,
        fdwRevocationChecks: WTD_REVOKE_WHOLECHAIN,
        dwUnionChoice: WTD_CHOICE_FILE,
        Anonymous: WINTRUST_DATA_0 { pFile: &mut info },
        dwStateAction: WTD_STATEACTION_VERIFY,
        dwProvFlags: WTD_DISABLE_MD2_MD4 | WTD_REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT,
        ..Default::default()
    };
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    let parent = HWND(INVALID_HANDLE_VALUE.0);
    // SAFETY: path, image and the pointed-to file info outlive VERIFY and
    // CLOSE. Only zero indicates success. No provider pointer escapes CLOSE.
    unsafe {
        let status = WinVerifyTrust(parent, &mut action, (&raw mut data).cast());
        let valid = status == 0 && google_leaf(data.hWVTStateData);
        data.dwStateAction = WTD_STATEACTION_CLOSE;
        WinVerifyTrust(parent, &mut action, (&raw mut data).cast());
        valid
    }
}

// Read the signer that Windows actually verified, not a certificate
// enumerated separately from the executable or a timestamp countersigner.
unsafe fn google_leaf(state: HANDLE) -> bool {
    if state.is_invalid() {
        return false;
    }
    // SAFETY: the caller holds the verified trust state open for this call.
    unsafe {
        let provider = WTHelperProvDataFromStateData(state);
        if provider.is_null() {
            return false;
        }
        let signer = WTHelperGetProvSignerFromChain(provider, 0, false, 0);
        if signer.is_null() {
            return false;
        }
        let Some(leaf) = WTHelperGetProvCertFromChain(signer, 0).as_ref() else {
            return false;
        };
        if leaf.pCert.is_null() {
            return false;
        }
        let mut name = [0u16; 256];
        let count = CertGetNameStringW(
            leaf.pCert,
            CERT_NAME_ATTR_TYPE,
            0,
            Some(szOID_ORGANIZATION_NAME.as_ptr().cast()),
            Some(&mut name),
        ) as usize;
        count > 1
            && count <= name.len()
            && name[..count - 1]
                .iter()
                .copied()
                .eq("Google LLC".encode_utf16())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_local_executable_is_a_candidate() {
        assert!(local(Path::new(r"C:\Program Files\Google\Client.EXE")));
        for bad in [
            r"\\example\files\client.exe",
            r"C:relative.exe",
            "C:\\client.cmd",
            "client.exe",
        ] {
            assert!(!local(Path::new(bad)));
        }
    }

    #[test]
    fn an_unsigned_test_binary_is_never_an_official_client() {
        assert!(google(&std::env::current_exe().unwrap()).is_err());
    }

    #[test]
    #[ignore = "Windows CI supplies a signed Google executable"]
    fn verify_google_signature_on_the_runner() {
        let path = std::env::var_os("TAPSHIFT_AUTHENTICODE_TEST").unwrap();
        google(Path::new(&path)).unwrap();
    }
}
