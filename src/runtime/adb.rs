//! Passive queries use an existing server. A private endpoint is only created
//! by the explicit Waydroid verification action and never falls back to TCP.
pub(super) mod private;

use std::{
    io::{self, Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpStream},
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

// IDs are meaningful only on the server that supplied them.
pub(super) struct Transport {
    id: String,
    endpoint: Option<PathBuf>,
}

enum Stream {
    Shared(TcpStream),
    Private(UnixStream),
}

struct Socket {
    stream: Stream,
    deadline: Instant,
}

fn remaining(deadline: Instant) -> io::Result<Duration> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        Err(io::Error::from(io::ErrorKind::TimedOut))
    } else {
        Ok(remaining)
    }
}

impl Read for Socket {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let timeout = Some(remaining(self.deadline)?);
        match &mut self.stream {
            Stream::Shared(s) => {
                s.set_read_timeout(timeout)?;
                s.read(buf)
            }
            Stream::Private(s) => {
                s.set_read_timeout(timeout)?;
                s.read(buf)
            }
        }
    }
}

fn socket(endpoint: Option<&Path>, deadline: Instant) -> io::Result<Socket> {
    let timeout = remaining(deadline)?.min(Duration::from_millis(300));
    let stream = match endpoint {
        Some(path) => Stream::Private(UnixStream::connect(path)?),
        None => Stream::Shared(TcpStream::connect_timeout(
            &SocketAddr::from((Ipv4Addr::LOCALHOST, 5037)),
            timeout,
        )?),
    };
    Ok(Socket { stream, deadline })
}

// ADB smart-socket requests carry a four-digit hexadecimal length and receive OKAY/FAIL.
fn request(socket: &mut Socket, service: &str) -> io::Result<()> {
    let timeout = Some(remaining(socket.deadline)?);
    let frame = format!("{:04x}{service}", service.len());
    match &mut socket.stream {
        Stream::Shared(s) => {
            s.set_write_timeout(timeout)?;
            s.write_all(frame.as_bytes())?;
        }
        Stream::Private(s) => {
            s.set_write_timeout(timeout)?;
            s.write_all(frame.as_bytes())?;
        }
    }
    let mut status = [0; 4];
    socket.read_exact(&mut status)?;
    if &status == b"OKAY" {
        Ok(())
    } else {
        Err(io::Error::other("ADB отклонил запрос"))
    }
}

fn query(endpoint: Option<&Path>, service: &str, deadline: Instant) -> io::Result<String> {
    let mut stream = socket(endpoint, deadline)?;
    request(&mut stream, service)?;
    let mut header = [0; 4];
    stream.read_exact(&mut header)?;
    let len = std::str::from_utf8(&header)
        .ok()
        .and_then(|s| usize::from_str_radix(s, 16).ok())
        .ok_or_else(|| io::Error::other("Неверный ответ ADB"))?;
    let mut bytes = vec![0; len];
    stream.read_exact(&mut bytes)?;
    String::from_utf8(bytes).map_err(io::Error::other)
}

fn transport_id<'a>(devices: &'a str, serial: &str) -> Result<Option<&'a str>, &'static str> {
    let mut matching = devices.lines().filter_map(|line| {
        let mut fields = line.split_whitespace();
        (fields.next() == Some(serial)).then_some(fields)
    });
    let Some(mut fields) = matching.next() else {
        return Ok(None);
    };
    if matching.next().is_some() {
        return Err("ADB сообщил несколько подключений к этому Waydroid.");
    }
    match fields.next() {
        Some("device") => {}
        Some("unauthorized") => {
            return Err(
                "Android не разрешил подключение ADB к Waydroid. Проверка подписей недоступна.",
            );
        }
        _ => return Err("Соединение ADB с Waydroid прервано. Проверьте подключение."),
    }
    let mut ids = fields.filter_map(|s| s.strip_prefix("transport_id:"));
    let id = ids.next().filter(|id| {
        id.bytes().all(|c| c.is_ascii_digit()) && id.parse::<u64>().is_ok_and(|n| n > 0)
    });
    if id.is_none() || ids.next().is_some() {
        return Err("ADB не указал однозначный идентификатор подключения к Waydroid.");
    }
    Ok(id)
}

pub(super) fn connected_transport(
    serial: &str,
    deadline: Instant,
) -> Result<Option<Transport>, String> {
    let deadline = deadline.min(Instant::now() + Duration::from_millis(400));
    let list = match query(None, "host:devices-l", deadline) {
        Ok(list) => list,
        Err(e) if e.kind() == io::ErrorKind::ConnectionRefused => return Ok(None),
        Err(_) => return Err("Не удалось получить список подключений локального ADB.".into()),
    };
    Ok(transport_id(&list, serial)?.map(|id| Transport {
        id: id.into(),
        endpoint: None,
    }))
}

pub(super) fn active_user(transport: &Transport, deadline: Instant) -> Option<u32> {
    shell(transport, "am get-current-user", deadline)
        .ok()?
        .trim()
        .parse()
        .ok()
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct InstalledPackage {
    pub installer: Option<String>,
}

pub(super) fn package(
    transport: &Transport,
    user: u32,
    package: &str,
    deadline: Instant,
) -> io::Result<Option<InstalledPackage>> {
    // The package name comes from the project catalog. Both reads use the
    // same transport ID so a reconnect cannot redirect the second query.
    let deadline = deadline.min(Instant::now() + Duration::from_secs(2));
    let text = shell(
        transport,
        &format!("pm list packages -e -i --user {user} {package}"),
        deadline,
    )?;
    parse_package(&text, package)
}

pub(super) fn shell(transport: &Transport, command: &str, deadline: Instant) -> io::Result<String> {
    let mut stream = socket(transport.endpoint.as_deref(), deadline)?;
    request(&mut stream, &format!("host:transport-id:{}", transport.id))?;
    request(&mut stream, &format!("shell:{command}"))?;
    let mut text = String::new();
    // dumpsys output can include multiple tasks, but this is a local query.
    // Bound the successful read as well as the deadline and reject truncation.
    stream.take(262_145).read_to_string(&mut text)?;
    if text.len() > 262_144 {
        return Err(io::Error::other("Ответ ADB превышает допустимый размер"));
    }
    Ok(text)
}

pub(super) fn resumed_activity<'a>(text: &'a str, user: u32, package: &str) -> Option<&'a str> {
    let parse = |record: &'a str| {
        let record = record.trim_start().strip_prefix("ActivityRecord{")?;
        // Android 13 can close the component record before the task number.
        let (record, _) = record.split_once('}')?;
        let mut fields = record.split_whitespace();
        let owner = fields.nth(1)?.strip_prefix('u')?.parse::<u32>().ok()?;
        let (name, activity) = fields.next()?.split_once('/')?;
        (owner == user && name == package && !activity.is_empty()).then_some(activity)
    };
    // Android 13's Task.dump prints topResumedActivity for each task.
    // ActivityTaskManagerService.dumpActivitiesLocked also prints one global
    // ResumedActivity for the focused root task, after the per-task records.
    let mut lines = text.lines().map(str::trim_start);
    let mut focused = lines
        .clone()
        .filter_map(|s| s.strip_prefix("ResumedActivity:"));
    if let Some(record) = focused.next() {
        if focused.next().is_some() {
            return None;
        }
        return parse(record);
    }
    if let Some(record) = lines
        .clone()
        .find_map(|s| s.strip_prefix("topResumedActivity="))
    {
        return parse(record);
    }
    lines.find_map(|line| {
        parse(
            line.strip_prefix("mResumedActivity:")
                .or_else(|| line.strip_prefix("mResumedActivity="))?,
        )
    })
}

fn parse_package(text: &str, package: &str) -> io::Result<Option<InstalledPackage>> {
    let mut installed = None;
    for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
        let mut fields = line.split_whitespace();
        let invalid = || io::Error::other("Неверный ответ Android о пакете");
        let name = fields
            .next()
            .and_then(|field| field.strip_prefix("package:"))
            .ok_or_else(invalid)?;
        let installer = fields
            .next()
            .and_then(|field| field.strip_prefix("installer="))
            .ok_or_else(invalid)?;
        if fields.next().is_some() {
            return Err(invalid());
        }
        if name == package {
            if installed.is_some() {
                return Err(invalid());
            }
            installed = Some(InstalledPackage {
                installer: (!installer.is_empty() && installer != "null")
                    .then(|| installer.to_owned()),
            });
        }
    }
    Ok(installed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selects_only_an_authorized_matching_transport() {
        let devices = "phone device transport_id:5\n192.168.240.2:5555 unauthorized transport_id:6\n192.168.240.3:5555 device product:waydroid transport_id:12";
        assert_eq!(transport_id(devices, "192.168.240.3:5555"), Ok(Some("12")));
        assert!(transport_id(devices, "192.168.240.2:5555").is_err());
        assert_eq!(transport_id(devices, "192.168.240.4:5555"), Ok(None));
        for invalid in [
            "local offline transport_id:5",
            "local device transport_id:0",
            "local device transport_id:5 transport_id:6",
            "local device transport_id:5\nlocal device transport_id:6",
        ] {
            assert!(transport_id(invalid, "local").is_err());
        }
    }

    #[test]
    fn distinguishes_an_absent_package_from_an_unknown_installer() {
        let text = "package:com.game.extra installer=com.store\r\npackage:com.game  installer=com.android.vending\r\n";
        assert_eq!(
            parse_package(text, "com.game").unwrap(),
            Some(InstalledPackage {
                installer: Some("com.android.vending".into())
            })
        );
        assert_eq!(
            parse_package("package:com.game installer=null", "com.game").unwrap(),
            Some(InstalledPackage { installer: None })
        );
        assert_eq!(
            parse_package(
                "package:com.game.extra installer=com.android.shell",
                "com.game"
            )
            .unwrap(),
            None
        );
        assert!(parse_package("Error: unknown user", "com.game").is_err());
    }

    #[test]
    fn focused_store_overrides_a_resumed_game_in_another_window() {
        let task = "    topResumedActivity=ActivityRecord{a u10 com.game/.Game t1}";
        let store = "  ResumedActivity: ActivityRecord{b u10 com.android.vending/.Details} t2}";
        for dump in [format!("{task}\r\n{store}"), format!("{store}\n{task}")] {
            assert_eq!(
                resumed_activity(&dump, 10, "com.android.vending"),
                Some(".Details")
            );
            assert!(resumed_activity(&dump, 10, "com.game").is_none());
        }
    }

    #[test]
    fn invalid_or_ambiguous_focus_never_falls_back_to_another_window() {
        let task = "topResumedActivity=ActivityRecord{a u10 com.game/.Game t1}";
        for focus in [
            "null",
            "ActivityRecord{b u0 com.game/.Game t2}",
            "ActivityRecord{b u10 com.game.other/.Game t2}",
            "ActivityRecord{b u10",
            "ActivityRecord{b u10 com.game/.Game",
            "ActivityRecord{b u10 com.game/.Game t2}\nResumedActivity: null",
        ] {
            let dump = format!("{task}\n  ResumedActivity: {focus}");
            assert!(resumed_activity(&dump, 10, "com.game").is_none());
        }
    }

    #[test]
    fn without_global_focus_the_top_task_wins_over_legacy_records() {
        let background = "    mResumedActivity: ActivityRecord{a u0 com.game/.Main t5}";
        for top in [
            "topResumedActivity=ActivityRecord{c u0 com.other/.Main} t9}",
            "topResumedActivity=ActivityRecord{c u10 com.game/.Main} t9}",
            "topResumedActivity=null",
        ] {
            assert!(resumed_activity(&format!("{background}\n{top}"), 0, "com.game").is_none());
            assert!(resumed_activity(&format!("{top}\n{background}"), 0, "com.game").is_none());
        }
        let play = "    topResumedActivity=ActivityRecord{96aa19e u0 com.android.vending/com.google.android.finsky.unauthenticated.activity.UnauthenticatedMainActivity} t9}\n      topResumedActivity=ActivityRecord{6287915 u0 com.android.launcher3/.uioverrides.QuickstepLauncher} t6}";
        assert_eq!(
            resumed_activity(play, 0, "com.android.vending"),
            Some("com.google.android.finsky.unauthenticated.activity.UnauthenticatedMainActivity")
        );
        assert!(resumed_activity(play, 0, "com.android.launcher3").is_none());
    }

    #[test]
    fn resumed_activity_must_match_the_active_profile_and_exact_package() {
        let dump = "    topResumedActivity=ActivityRecord{ab7 u10 com.game/.Main t34}\n\
                    Hist #0: ActivityRecord{ced u10 com.game.extra/.Main t35}";
        assert_eq!(resumed_activity(dump, 10, "com.game"), Some(".Main"));
        assert!(resumed_activity(dump, 0, "com.game").is_none());
        assert!(resumed_activity(dump, 10, "com.game.extra").is_none());
        assert!(resumed_activity("topResumedActivity=null", 10, "com.game").is_none());
        assert_eq!(
            resumed_activity(
                "mResumedActivity: ActivityRecord{a17 u0 com.game/.Main t3}",
                0,
                "com.game"
            ),
            Some(".Main")
        );
    }
}
