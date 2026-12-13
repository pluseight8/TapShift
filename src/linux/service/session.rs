//! Small Waydroid 1.6.3 session provider. The distro container manager
//! still mounts the image, checks the caller and owns the LXC lifecycle.
//! No clipboard synchronizer, Android notification listener, package
//! inventory or desktop file generator is started by TapShift.
use super::{CHANGED, DBUS, Identity, SESSION, Service, State, pid_of, request};
use anyhow::{Context, Result, ensure};
use gio::{
    BusNameWatcherFlags, DBusCallFlags, DBusNodeInfo,
    glib::{self, MainLoop, variant::ToVariant},
};
use rustix::process::{Signal, getgid, getuid};
use std::{
    cell::Cell,
    collections::HashMap,
    path::Path,
    process::{self, Child},
    rc::Rc,
};

const NODE: &str = r#"<node>
    <interface name="id.waydro.SessionManager">
        <method name="Stop"/>
    </interface>
</node>"#;

fn describe(home: &Path, runtime: &Path, display: String) -> Result<HashMap<String, String>> {
    let path = |p: &Path| -> Result<String> {
        let s = p.to_str().context("Не удалось прочитать путь профиля.")?;
        ensure!(
            p.is_absolute() && !s.contains(['\n', '\r']),
            "Неверный путь профиля."
        );
        Ok(s.to_owned())
    };
    let user = glib::user_name()
        .into_string()
        .ok()
        .context("Не удалось определить имя пользователя.")?;
    let fields = [
        ("user_name", user),
        ("user_id", getuid().as_raw().to_string()),
        ("group_id", getgid().as_raw().to_string()),
        ("pid", process::id().to_string()),
        ("host_user", path(&glib::home_dir())?),
        ("xdg_data_home", path(home)?),
        ("xdg_runtime_dir", path(runtime)?),
        ("wayland_display", display),
        ("pulse_runtime_path", path(&runtime.join("pulse"))?),
        ("state", "STOPPED".into()),
        ("lcd_density", "0".into()),
        ("background_start", "true".into()),
        ("waydroid_user_state", path(&home.join("waydroid"))?),
        ("waydroid_data", path(&home.join("waydroid/data"))?),
    ];
    Ok(fields
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value))
        .collect())
}

impl Service {
    fn own_session_name(&self) -> Result<()> {
        // DBUS_NAME_FLAG_DO_NOT_QUEUE. Never displace or wait behind an
        // existing session, including another one owned by the same UID.
        let (reply,) = request(
            &self.desktop,
            DBUS,
            "/org/freedesktop/DBus",
            DBUS,
            "RequestName",
            (SESSION, 4u32),
        )?
        .get::<(u32,)>()
        .context(CHANGED)?;
        ensure!(
            reply == 1 && pid_of(&self.desktop, SESSION)? == process::id(),
            "Уже запущен другой сеанс Waydroid."
        );
        Ok(())
    }

    fn lifecycle(&self, method: &str, body: impl ToVariant) -> Result<()> {
        self.system
            .call_sync(
                Some(&self.name),
                "/ContainerManager",
                "id.waydro.ContainerManager",
                method,
                Some(&body.to_variant()),
                None,
                DBusCallFlags::NO_AUTO_START,
                45_000,
                gio::Cancellable::NONE,
            )
            .context("Служба контейнера Waydroid не ответила.")?;
        Ok(())
    }

    fn stop_owned(&self, identity: &Identity) -> Result<()> {
        let (fields,) = self
            .call("GetSession")?
            .get::<(HashMap<String, String>,)>()
            .context(CHANGED)?;
        if fields.is_empty() {
            return Ok(());
        }
        let mine = super::classify(
            &identity.home,
            getuid().as_raw(),
            Some(process::id()),
            &fields,
        )?;
        ensure!(
            matches!(mine, State::Ready { .. } | State::Booting),
            CHANGED
        );
        // false means the session itself is already quitting. Do not send
        // a second signal or a request to a replacement container.
        self.lifecycle("Stop", (false,))
    }

    pub(in crate::linux) fn serve(
        &self,
        identity: &Identity,
        runtime: &Path,
        target: String,
        worker: Option<Child>,
    ) -> Result<()> {
        let details = describe(&identity.home, runtime, target)?;
        let main = MainLoop::new(None, false);
        let info = DBusNodeInfo::for_xml(NODE)?
            .lookup_interface("id.waydro.SessionManager")
            .context(CHANGED)?;
        let stop = main.clone();
        let _endpoint = self
            .desktop
            .register_object("/SessionManager", &info)
            .method_call(move |_bus, _sender, _path, interface, method, _, reply| {
                if interface == Some("id.waydro.SessionManager") && method == "Stop" {
                    reply.return_value(None);
                    stop.quit();
                } else {
                    reply.return_dbus_error(
                        "org.freedesktop.DBus.Error.UnknownMethod",
                        "No such method",
                    );
                }
            })
            .build()?;
        self.own_session_name()?;
        // This is a dedicated process. All watches are scoped to this one
        // lifetime and serviced by the same thread.
        for bus in [&self.desktop, &self.system] {
            bus.set_exit_on_close(false);
            let stop = main.clone();
            bus.connect_closed(move |_, _, _| stop.quit());
        }
        let disconnected = Rc::new(Cell::new(false));
        let gone = disconnected.clone();
        let stop = main.clone();
        let _watch = gio::bus_watch_name_on_connection(
            &self.system,
            &self.name,
            BusNameWatcherFlags::NONE,
            |_, _, _| {},
            move |_, _| {
                gone.set(true);
                stop.quit();
            },
        );
        for sig in [Signal::TERM, Signal::INT, Signal::HUP, Signal::USR1] {
            let stop = main.clone();
            glib_unix::unix_signal_add_local_once(sig.as_raw(), move || stop.quit());
        }
        if let Some(mut worker) = worker {
            ensure!(
                worker.try_wait()?.is_none(),
                "Управление отключилось до запуска Android."
            );
            let stop = main.clone();
            glib::child_watch_add_local(glib::Pid(worker.id() as i32), move |_, _| stop.quit());
        }
        identity.check()?;
        ensure!(self.state(identity)? == State::Booting, CHANGED);
        // The acquired desktop name with no container session is the one
        // valid Booting state here. Do not proceed if ownership changed.
        let (session,) = self
            .call("GetSession")?
            .get::<(HashMap<String, String>,)>()
            .context(CHANGED)?;
        ensure!(session.is_empty(), CHANGED);
        if let Err(e) = self.lifecycle("Start", (details,)) {
            let _ = self.stop_owned(identity);
            return Err(e);
        }
        if !self.desktop.is_closed() && !self.system.is_closed() {
            main.run();
        }
        if !disconnected.get() && !self.system.is_closed() {
            self.stop_owned(identity)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn actual_uid_pid_and_private_paths_only() {
        let h = Path::new("/var/lib/tapshift-a13/session.9Aa2ctP1/user");
        let run = Path::new("/run/user/1000");
        let fields = describe(h, run, "tapshift-input-qke12xpPqp/w".into()).unwrap();
        assert_eq!(fields["pid"], process::id().to_string());
        assert_eq!(fields["user_id"], getuid().as_raw().to_string());
        assert_eq!(
            fields["waydroid_data"],
            h.join("waydroid/data").to_str().unwrap()
        );
        assert_eq!(fields["background_start"], "true");
        assert_eq!(fields["pulse_runtime_path"], "/run/user/1000/pulse");
        assert_eq!(fields.len(), 14);
        assert!(describe(Path::new("/x\ny"), run, "w".into()).is_err());
    }
}
