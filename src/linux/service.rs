//! Talk to an existing container by its unique bus name. NO_AUTO_START matters
//! for status queries and for detecting a service being replaced during launch.
mod session;
use super::registration::Identity;
use anyhow::{Context, Result, bail, ensure};
use gio::{
    BusType, DBusCallFlags, DBusConnection,
    glib::{Variant, variant::ToVariant},
};
use std::{collections::HashMap, path::Path};

const CONTAINER: &str = "id.waydro.Container";
const SESSION: &str = "id.waydro.Session";
const DBUS: &str = "org.freedesktop.DBus";
const UNIT: &str = "/org/freedesktop/systemd1/unit/tapshift_2dwaydroid_2da13_2eservice";
const CONFLICT: &str = "Waydroid занят другим сеансом. TapShift сохранил его без изменений.";
const CHANGED: &str = "Сеанс Android сменился. Повторите запуск.";

#[derive(Debug, PartialEq, Eq)]
pub(super) enum State {
    Idle,
    Booting,
    Ready { pid: u32, frozen: bool },
}

pub(super) struct Service {
    system: DBusConnection,
    desktop: DBusConnection,
    pub name: String,
}

fn request(
    bus: &DBusConnection,
    name: &str,
    path: &str,
    interface: &str,
    method: &str,
    args: impl ToVariant,
) -> Result<Variant> {
    bus.call_sync(
        Some(name),
        path,
        interface,
        method,
        Some(&args.to_variant()),
        None,
        DBusCallFlags::NO_AUTO_START,
        5000,
        gio::Cancellable::NONE,
    )
    .context("Системная служба Android не ответила.")
}

fn dbus(bus: &DBusConnection, method: &str, name: &str) -> Result<Variant> {
    request(bus, DBUS, "/org/freedesktop/DBus", DBUS, method, (name,))
}

fn pid_of(bus: &DBusConnection, name: &str) -> Result<u32> {
    let (pid,) = dbus(bus, "GetConnectionUnixProcessID", name)?
        .get::<(u32,)>()
        .context(CHANGED)?;
    ensure!(pid > 1, CHANGED);
    Ok(pid)
}

fn classify(
    home: &Path,
    uid: u32,
    session_pid: Option<u32>,
    fields: &HashMap<String, String>,
) -> Result<State> {
    if fields.is_empty() {
        return Ok(if session_pid.is_some() {
            State::Booting
        } else {
            State::Idle
        });
    }
    let field = |key: &str| fields.get(key).map(String::as_str);
    ensure!(
        field("user_id").and_then(|s| s.parse::<u32>().ok()) == Some(uid)
            && field("xdg_data_home").map(Path::new) == Some(home)
            && field("waydroid_data").map(Path::new) == Some(home.join("waydroid/data").as_path()),
        CONFLICT
    );
    let pid = field("pid")
        .and_then(|s| s.parse::<u32>().ok())
        .filter(|p| *p > 1)
        .context(CONFLICT)?;
    ensure!(session_pid == Some(pid), CONFLICT);
    match field("state") {
        Some("RUNNING") => Ok(State::Ready { pid, frozen: false }),
        Some("FROZEN") => Ok(State::Ready { pid, frozen: true }),
        Some("STOPPED" | "STARTING" | "STOPPING" | "THAWED" | "FREEZING") => Ok(State::Booting),
        _ => bail!("Waydroid вернул неизвестное состояние."),
    }
}

impl Service {
    pub fn connect() -> Result<Self> {
        let system = gio::bus_get_sync(BusType::System, gio::Cancellable::NONE)?;
        let desktop = gio::bus_get_sync(BusType::Session, gio::Cancellable::NONE)?;
        let (name,) = dbus(&system, "GetNameOwner", CONTAINER)?
            .get::<(String,)>()
            .context(CHANGED)?;
        let (value,) = request(
            &system,
            "org.freedesktop.systemd1",
            UNIT,
            "org.freedesktop.DBus.Properties",
            "Get",
            ("org.freedesktop.systemd1.Service", "MainPID"),
        )?
        .get::<(Variant,)>()
        .context(CHANGED)?;
        ensure!(
            value.get::<u32>() == Some(pid_of(&system, &name)?),
            CONFLICT
        );
        Ok(Self {
            system,
            desktop,
            name,
        })
    }

    fn call(&self, method: &str) -> Result<Variant> {
        request(
            &self.system,
            &self.name,
            "/ContainerManager",
            "id.waydro.ContainerManager",
            method,
            (),
        )
    }

    fn unit_active(bus: &DBusConnection, unit: &str) -> bool {
        request(
            bus,
            "org.freedesktop.systemd1",
            &format!("/org/freedesktop/systemd1/unit/{unit}"),
            "org.freedesktop.DBus.Properties",
            "Get",
            ("org.freedesktop.systemd1.Unit", "ActiveState"),
        )
        .ok()
        .and_then(|r| r.get::<(Variant,)>())
        .and_then(|(v,)| v.get::<String>())
        .is_some_and(|state| matches!(state.as_str(), "active" | "activating" | "reloading"))
    }

    pub fn broker_active(&self) -> bool {
        Self::unit_active(&self.desktop, "tapshift_2dplay_2dsession_2eservice")
    }

    pub fn temporary_active(&self) -> bool {
        Self::unit_active(&self.system, "tapshift_2dtemporary_2dwaydroid_2eservice")
    }

    pub fn state(&self, identity: &Identity) -> Result<State> {
        Ok(self.inspect(identity)?.0)
    }

    pub fn inspect(&self, identity: &Identity) -> Result<(State, Option<String>)> {
        identity.check()?;
        let (fields,) = self
            .call("GetSession")?
            .get::<(HashMap<String, String>,)>()
            .context(CHANGED)?;
        let (running,) = dbus(&self.desktop, "NameHasOwner", SESSION)?
            .get::<(bool,)>()
            .context(CHANGED)?;
        let desktop_pid = running
            .then(|| pid_of(&self.desktop, SESSION))
            .transpose()?;
        let state = classify(
            &identity.home,
            rustix::process::getuid().as_raw(),
            desktop_pid,
            &fields,
        )?;
        Ok((state, fields.get("wayland_display").cloned()))
    }

    pub fn resume(&self, identity: &Identity, pid: u32) -> Result<()> {
        match self.state(identity)? {
            State::Ready {
                pid: actual,
                frozen,
            } if actual == pid => {
                if frozen {
                    self.call("Unfreeze")?;
                }
                Ok(())
            }
            _ => bail!(CHANGED),
        }
    }

    pub fn stop(&self, identity: &Identity, expected: Option<u32>) -> Result<()> {
        let State::Ready { pid, .. } = self.state(identity)? else {
            bail!("Нет работающего сеанса TapShift.");
        };
        let (owner,) = dbus(&self.desktop, "GetNameOwner", SESSION)?
            .get::<(String,)>()
            .context(CHANGED)?;
        ensure!(
            expected.is_none_or(|value| value == pid) && pid_of(&self.desktop, &owner)? == pid,
            CHANGED
        );
        identity.check()?;
        request(
            &self.desktop,
            &owner,
            "/SessionManager",
            "id.waydro.SessionManager",
            "Stop",
            (),
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reject_other_profiles_or_reused_session_names() {
        let home = Path::new("/a");
        let mut fields = HashMap::new();
        assert_eq!(classify(home, 1000, None, &fields).unwrap(), State::Idle);
        assert_eq!(
            classify(home, 1000, Some(28), &fields).unwrap(),
            State::Booting
        );
        for (k, v) in [
            ("user_id", "1000"),
            ("pid", "28"),
            ("xdg_data_home", "/a"),
            ("waydroid_data", "/a/waydroid/data"),
            ("state", "FROZEN"),
        ] {
            fields.insert(k.to_owned(), v.to_owned());
        }
        let inspect = |p| classify(home, 1000, p, &fields);
        assert!(inspect(None).is_err());
        assert!(inspect(Some(27)).is_err());
        assert_eq!(
            inspect(Some(28)).unwrap(),
            State::Ready {
                pid: 28,
                frozen: true
            }
        );
        assert!(classify(home, 1001, Some(28), &fields).is_err());
        for key in ["user_id", "pid", "xdg_data_home", "waydroid_data", "state"] {
            let mut other = fields.clone();
            other.insert(key.into(), "other".into());
            assert!(classify(home, 1000, Some(28), &other).is_err());
        }
    }
}
