//! A single user-initiated connection for the Waydroid session on this PC.
use super::{Transport, query, transport_id};
use crate::runtime::{command::run, lifecycle::runtime_dir};
use base64::{Engine, engine::general_purpose::STANDARD};
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::{self, BufRead, BufReader, Read, Write},
    net::Ipv4Addr,
    os::{
        fd::OwnedFd,
        unix::{fs::PermissionsExt, net::UnixStream, process::CommandExt},
    },
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const ADB_SHA256: &str = "7c8042370cb04ad0f6ead179174d8cc52f119ffbcafdefe6db9a4db49b731f95";
const ADB_BYTES: u64 = 11_114_880;
const NO_ADB: &str =
    "Для разовой проверки нужна сборка TapShift с проверенным ADB. Откройте AppImage.";
const NO_ROUTE: &str = "Не удалось подтвердить локальный адрес Waydroid. Подключение отменено.";
const SERVER_ERROR: &str = "Не удалось запустить изолированный ADB для Waydroid.";

// The AppImage pins the build that honors ADB_USB, ADB_MDNS and ADB_EMU.
// Do not invoke arbitrary versions from PATH or a user's SDK.
fn binary() -> Result<PathBuf, String> {
    let exe = env::current_exe().map_err(|_| NO_ADB)?;
    let dir = exe.parent().and_then(Path::parent).ok_or(NO_ADB)?;
    let path = dir.join("libexec/tapshift/adb");
    let meta = path.symlink_metadata().map_err(|_| NO_ADB)?;
    if !meta.is_file() || meta.len() != ADB_BYTES || meta.permissions().mode() & 0o111 == 0 {
        return Err(NO_ADB.into());
    }
    let file = fs::File::open(&path).map_err(|_| NO_ADB)?;
    let mut digest = Sha256::new();
    io::copy(&mut file.take(ADB_BYTES + 1), &mut digest).map_err(|_| NO_ADB)?;
    if format!("{:x}", digest.finalize()) != ADB_SHA256 {
        return Err(NO_ADB.into());
    }
    Ok(path)
}

fn address(serial: &str) -> Option<Ipv4Addr> {
    let ip: Ipv4Addr = serial.strip_suffix(":5555")?.parse().ok()?;
    // The stock waydroid-net.sh bridge and DHCP range.
    matches!(ip.octets(), [192, 168, 240, 2..=254]).then_some(ip)
}

fn local_route(ip: Ipv4Addr, json: &str) -> bool {
    let Ok(routes) = serde_json::from_str::<Vec<serde_json::Value>>(json) else {
        return false;
    };
    let [route] = routes.as_slice() else {
        return false;
    };
    route["dst"] == ip.to_string()
        && route["dev"] == "waydroid0"
        && route["prefsrc"] == "192.168.240.1"
        && route.get("gateway").is_none()
        && route.get("via").is_none()
        && route.get("type").is_none_or(|kind| kind == "unicast")
}

fn require_bridge(serial: &str, deadline: Instant) -> Result<(), String> {
    let ip = address(serial).ok_or(NO_ROUTE)?;
    let output = run(
        "ip",
        &["-j", "-4", "route", "get", &ip.to_string()],
        deadline,
    )?;
    if !local_route(ip, &output) {
        return Err(NO_ROUTE.into());
    }
    Ok(())
}

// A worker owns the temporary HOME and the foreground ADB child. Its only
// input is a pipe kept open by the GUI. EOF also works when the GUI dies
// during the Android dialog and Drop does not run in the background thread.
pub(crate) fn serve() -> Result<(), String> {
    let adb = binary()?;
    let home = tempfile::Builder::new()
        .prefix("tapshift-adb-")
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(runtime_dir()?)
        .map_err(|_| SERVER_ERROR)?;
    let dir = home.path();
    let socket = dir.join("server.sock");
    let endpoint = socket
        .to_str()
        .filter(|s| !s.contains('\n') && s.len() < 108)
        .ok_or(SERVER_ERROR)?;
    let mut child = Command::new(adb)
        .env_clear()
        .env("HOME", dir)
        .env("TMPDIR", dir)
        .env("ANDROID_USER_HOME", dir)
        .env("ADB_USB", "0")
        .env("ADB_EMU", "0")
        .env("ADB_MDNS", "0")
        .current_dir(dir)
        .args([
            "-L",
            &format!("localfilesystem:{endpoint}"),
            "server",
            "nodaemon",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| SERVER_ERROR)?;
    let result = supervise(&mut child, &socket);
    let _ = child.kill();
    let _ = child.wait();
    result
}

fn supervise(child: &mut Child, socket: &Path) -> Result<(), String> {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline && child.try_wait().map_err(|_| SERVER_ERROR)?.is_none() {
        match query(Some(socket), "host:devices-l", deadline) {
            Ok(list) if list.trim().is_empty() => {
                let mut out = io::stdout().lock();
                writeln!(out, "{}", socket.display())
                    .and_then(|_| out.flush())
                    .map_err(|_| SERVER_ERROR)?;
                let _ = io::stdin().read(&mut [0]);
                return Ok(());
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                ) =>
            {
                thread::sleep(Duration::from_millis(50))
            }
            _ => break,
        }
    }
    Err(SERVER_ERROR.into())
}

pub(in crate::runtime) struct Server(Child);

// Match the Android 13 ADB permission dialog (AdbDebuggingManager.getFingerprints).
// This is only a display value. Android decides whether to authorize the
// connection and the package signing certificates are checked with SHA-256.
fn dialog_fingerprint(public_key: &[u8]) -> Option<String> {
    let encoded = public_key.split(|b| b.is_ascii_whitespace()).next()?;
    let bytes = STANDARD.decode(encoded).ok()?;
    if bytes.len() != 524 {
        return None;
    }
    let hash = md5::Md5::digest(bytes);
    Some(
        hash.iter()
            .map(|b| format!("{b:02X}"))
            .collect::<Vec<_>>()
            .join(":"),
    )
}

fn temporary_fingerprint(socket: &Path) -> Option<String> {
    // Only the fresh server's public file. Never consult the host SDK or HOME.
    let path = socket.parent()?.join(".android/adbkey.pub");
    let meta = path.symlink_metadata().ok()?;
    if !meta.is_file() || meta.len() > 4096 {
        return None;
    }
    dialog_fingerprint(&fs::read(path).ok()?)
}

impl Drop for Server {
    fn drop(&mut self) {
        drop(self.0.stdin.take());
        let _ = self.0.wait();
    }
}

impl Server {
    fn spawn() -> Result<(Self, PathBuf), String> {
        let runtime = runtime_dir()?;
        let (reader, writer) = UnixStream::pair().map_err(|_| SERVER_ERROR)?;
        reader
            .set_read_timeout(Some(Duration::from_secs(7)))
            .map_err(|_| SERVER_ERROR)?;
        let worker = Command::new(env::current_exe().map_err(|_| SERVER_ERROR)?)
            .arg("--waydroid-adb-worker")
            .env_clear()
            .env("XDG_RUNTIME_DIR", &runtime)
            .stdin(Stdio::piped())
            .stdout(Stdio::from(OwnedFd::from(writer)))
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .map_err(|_| SERVER_ERROR)?;
        let server = Self(worker);
        let mut line = String::new();
        BufReader::new(reader.take(109))
            .read_line(&mut line)
            .map_err(|_| SERVER_ERROR)?;
        let socket = PathBuf::from(line.strip_suffix('\n').ok_or(NO_ADB)?);
        if socket.file_name().and_then(|n| n.to_str()) != Some("server.sock")
            || socket.parent().and_then(Path::parent) != Some(runtime.as_path())
        {
            return Err(SERVER_ERROR.into());
        }
        Ok((server, socket))
    }

    pub(in crate::runtime) fn connect(
        serial: &str,
        deadline: Instant,
        check: impl Fn() -> Result<(), String>,
        show_prompt: impl FnOnce(String) -> Result<(), String>,
    ) -> Result<(Self, Transport), String> {
        let (server, path) = Self::spawn()?;
        check()?;
        require_bridge(serial, deadline)?;
        let fingerprint = temporary_fingerprint(&path)
            .ok_or("Не удалось определить отпечаток временного ключа ADB. Подключение отменено.")?;
        show_prompt(fingerprint)?;
        check()?;
        // connect can report failure while the ordinary confirmation is
        // pending. Only the server inventory can establish authorization.
        query(
            Some(&path),
            &format!("host:connect:{serial}"),
            deadline.min(Instant::now() + Duration::from_secs(8)),
        )
        .map_err(|_| "ADB не смог подключиться к локальному Waydroid.")?;
        let deadline = deadline.min(Instant::now() + Duration::from_secs(60));
        let mut pending = false;
        while Instant::now() < deadline {
            check()?;
            let list = query(
                Some(&path),
                "host:devices-l",
                deadline.min(Instant::now() + Duration::from_secs(2)),
            )
            .map_err(|_| "Разовое соединение ADB прервано.")?;
            if let Some(id) = authorized(&list, serial, pending)? {
                return Ok((
                    server,
                    Transport {
                        id: id.into(),
                        endpoint: Some(path),
                    },
                ));
            }
            pending |= list.split_whitespace().nth(1) == Some("unauthorized");
            thread::sleep(Duration::from_millis(250));
        }
        Err("Android не подтвердил подключение за минуту. Если запрос остался на экране, нажмите в нём «Отмена» перед повторной проверкой.".into())
    }
}

fn authorized<'a>(
    list: &'a str,
    serial: &str,
    pending: bool,
) -> Result<Option<&'a str>, &'static str> {
    let stopped = "Android не разрешил разовое подключение или отключил Waydroid.";
    if list.lines().count() != 1 {
        return Err(stopped);
    }
    let mut fields = list.split_whitespace();
    if fields.next() != Some(serial) {
        return Err(stopped);
    }
    match fields.next() {
        Some("unauthorized") => Ok(None),
        Some("offline") if !pending => Ok(None),
        Some("device") => transport_id(list, serial),
        _ => Err(stopped),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const SERIAL: &str = "192.168.240.112:5555";

    #[test]
    fn adb_dialog_uses_only_the_new_public_key_without_its_comment() {
        let data = (0..524).map(|i| i as u8).collect::<Vec<_>>();
        let encoded = STANDARD.encode(data);
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("server.sock");
        let android = dir.path().join(".android");
        fs::create_dir(&android).unwrap();
        assert!(temporary_fingerprint(&socket).is_none());
        for suffix in ["", " test@lab\n"] {
            fs::write(android.join("adbkey.pub"), format!("{encoded}{suffix}")).unwrap();
            assert_eq!(
                temporary_fingerprint(&socket).as_deref(),
                Some("D1:FA:AD:19:50:F5:24:BB:39:77:DB:E2:1B:39:25:0A")
            );
        }
        assert!(dialog_fingerprint(b"invalid?").is_none());
        assert!(dialog_fingerprint(b"YQ==").is_none());
    }

    #[test]
    fn only_a_direct_waydroid_route_can_be_contacted() {
        for invalid in [
            "192.168.240.1:5555",
            "192.168.240.0:5555",
            "192.168.240.255:5555",
            "192.168.240.2:5556",
            "127.0.0.1:5555",
            "192.168.1.2:5555",
            "example.test:5555",
            "::1:5555",
        ] {
            assert_eq!(address(invalid), None);
        }
        let ip = address(SERIAL).unwrap();
        let reply = r#"[{"dst":"192.168.240.112","dev":"waydroid0","prefsrc":"192.168.240.1","flags":[],"uid":1000,"cache":[]}]"#;
        assert!(local_route(ip, reply));
        for other in [
            reply.replace("waydroid0", "enp1s0"),
            reply.replace(".112", ".113"),
            reply.replace("240.1\"", "240.3\""),
            reply.replace("prefsrc", "gateway"),
            reply.replace("flags", "gateway"),
            reply.replace("flags", "via"),
            reply.replace("flags", "type"),
            reply.replace("[{", "[{}, {"),
        ] {
            assert!(!local_route(ip, &other), "{other}");
        }
    }

    #[test]
    fn authorization_is_scoped_to_one_device_and_stops_on_rejection() {
        let reply = |state: &str| format!("{SERIAL} {state} transport_id:17\n");
        assert_eq!(authorized(&reply("offline"), SERIAL, false), Ok(None));
        assert_eq!(authorized(&reply("unauthorized"), SERIAL, false), Ok(None));
        assert!(authorized(&reply("offline"), SERIAL, true).is_err());
        assert_eq!(authorized(&reply("device"), SERIAL, true), Ok(Some("17")));
        for bad in [
            String::new(),
            reply("recovery"),
            reply("device").replace(".112:", ".113:"),
            reply("device") + &reply("device"),
            format!("{SERIAL} device\n"),
        ] {
            assert!(authorized(&bad, SERIAL, true).is_err());
        }
    }

    #[test]
    fn queries_stay_on_the_private_socket_and_fail_when_it_disappears() {
        use std::os::unix::net::UnixListener;
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("adb");
        let listener = UnixListener::bind(&socket).unwrap();
        let worker = thread::spawn(move || {
            let (mut client, _) = listener.accept().unwrap();
            client
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            for service in ["host:transport-id:19", "shell:am get-current-user"] {
                let frame = format!("{:04x}{service}", service.len());
                let mut actual = vec![0; frame.len()];
                client.read_exact(&mut actual).unwrap();
                assert_eq!(actual, frame.as_bytes());
                client.write_all(b"OKAY").unwrap();
            }
            client.write_all(b"10\r\n").unwrap();
        });
        let transport = Transport {
            id: "19".to_owned(),
            endpoint: Some(socket),
        };
        let deadline = Instant::now() + Duration::from_secs(3);
        assert_eq!(super::super::active_user(&transport, deadline), Some(10));
        worker.join().unwrap();
        assert_eq!(super::super::active_user(&transport, deadline), None);
    }
}
