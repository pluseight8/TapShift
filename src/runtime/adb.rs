//! Read from an existing local ADB server. Never start a daemon or connect a device.
use std::{
    io::{self, Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpStream},
    time::{Duration, Instant},
};

struct Socket {
    stream: TcpStream,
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
        self.stream
            .set_read_timeout(Some(remaining(self.deadline)?))?;
        self.stream.read(buf)
    }
}

fn socket(deadline: Instant) -> io::Result<Socket> {
    let timeout = remaining(deadline)?.min(Duration::from_millis(300));
    let stream =
        TcpStream::connect_timeout(&SocketAddr::from((Ipv4Addr::LOCALHOST, 5037)), timeout)?;
    Ok(Socket { stream, deadline })
}

// ADB smart-socket requests carry a four-digit hexadecimal length and receive OKAY/FAIL.
fn request(socket: &mut Socket, service: &str) -> io::Result<()> {
    socket
        .stream
        .set_write_timeout(Some(remaining(socket.deadline)?))?;
    socket
        .stream
        .write_all(format!("{:04x}{service}", service.len()).as_bytes())?;
    let mut status = [0; 4];
    socket.read_exact(&mut status)?;
    if &status == b"OKAY" {
        Ok(())
    } else {
        Err(io::Error::other("ADB отклонил запрос"))
    }
}

fn devices(deadline: Instant) -> io::Result<String> {
    let mut stream = socket(deadline)?;
    request(&mut stream, "host:devices-l")?;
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

pub(super) fn transport_id<'a>(devices: &'a str, serial: &str) -> Option<&'a str> {
    devices.lines().find_map(|line| {
        let mut fields = line.split_whitespace();
        if fields.next()? != serial || fields.next()? != "device" {
            return None;
        }
        let id = fields.find_map(|s| s.strip_prefix("transport_id:"))?;
        id.parse::<u64>().ok().filter(|&n| n > 0).map(|_| id)
    })
}

pub(super) fn connected_transport(serial: &str, deadline: Instant) -> Option<String> {
    let deadline = deadline.min(Instant::now() + Duration::from_millis(400));
    transport_id(&devices(deadline).ok()?, serial).map(str::to_owned)
}

pub(super) fn active_user(transport: &str, deadline: Instant) -> Option<u32> {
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
    transport: &str,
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

pub(super) fn shell(transport: &str, command: &str, deadline: Instant) -> io::Result<String> {
    let mut stream = socket(deadline)?;
    request(&mut stream, &format!("host:transport-id:{transport}"))?;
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

pub(super) fn resumed(text: &str, user: u32, package: &str) -> bool {
    text.lines().any(|line| {
        let line = line.trim_start();
        if !line.starts_with("topResumedActivity=")
            && !line.starts_with("mResumedActivity:")
            && !line.starts_with("mResumedActivity=")
        {
            return false;
        }
        let Some((_, record)) = line.split_once("ActivityRecord{") else {
            return false;
        };
        let mut fields = record.split_whitespace();
        let activity_user = fields.nth(1).and_then(|field| field.strip_prefix('u'));
        let activity_package = fields.next().and_then(|field| field.split_once('/'));
        activity_user.and_then(|value| value.parse::<u32>().ok()) == Some(user)
            && activity_package
                .is_some_and(|(name, activity)| name == package && !activity.is_empty())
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
        assert_eq!(transport_id(devices, "192.168.240.3:5555"), Some("12"));
        assert!(transport_id(devices, "192.168.240.2:5555").is_none());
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
    fn resumed_activity_must_match_the_active_profile_and_exact_package() {
        let dump = "    topResumedActivity=ActivityRecord{ab7 u10 com.game/.Main t34}\n\
                    Hist #0: ActivityRecord{ced u10 com.game.extra/.Main t35}";
        assert!(resumed(dump, 10, "com.game"));
        assert!(!resumed(dump, 0, "com.game"));
        assert!(!resumed(dump, 10, "com.game.extra"));
        assert!(!resumed("topResumedActivity=null", 10, "com.game"));
        assert!(resumed(
            "mResumedActivity: ActivityRecord{a17 u0 com.game/.Main t3}",
            0,
            "com.game"
        ));
    }
}
