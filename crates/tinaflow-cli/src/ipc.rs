use std::{env, io, time::Duration};

use rustix::{
    event::{poll, PollFd, PollFlags, Timespec},
    fd::OwnedFd,
    io::Errno,
    process::{pidfd_open, pidfd_send_signal, Pid, PidfdFlags, Signal},
};
use tinaflow_tray::TrayAction;
use tokio::{
    sync::{mpsc, oneshot},
    time::{sleep, timeout},
};
use zbus::{
    connection::Builder,
    fdo::{self, DBusProxy},
    object_server::ResponseDispatchNotifier,
    Connection, Proxy,
};

const SERVICE: &str = "org.tinaflow.Daemon";
const PATH: &str = "/org/tinaflow/Daemon";
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(30);
const SHUTDOWN_REPLY_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Clone, Copy)]
pub enum DictationMethod {
    Toggle,
    Stop,
    Status,
}

pub enum Request {
    Dictation(
        DictationMethod,
        oneshot::Sender<Result<&'static str, String>>,
    ),
    Open(TrayAction),
    Shutdown,
}

struct DaemonInterface(mpsc::Sender<Request>);

#[zbus::interface(name = "org.tinaflow.Daemon")]
impl DaemonInterface {
    async fn toggle_dictation(&self) -> fdo::Result<&'static str> {
        self.dictation(DictationMethod::Toggle).await
    }

    async fn stop_dictation(&self) -> fdo::Result<&'static str> {
        self.dictation(DictationMethod::Stop).await
    }

    async fn status(&self) -> fdo::Result<&'static str> {
        self.dictation(DictationMethod::Status).await
    }

    async fn open_settings(&self) -> fdo::Result<()> {
        self.send(Request::Open(TrayAction::ConfigureHotkey)).await
    }

    async fn open_history(&self) -> fdo::Result<()> {
        self.send(Request::Open(TrayAction::OpenHistory)).await
    }

    async fn open_uninstall(&self) -> fdo::Result<()> {
        self.send(Request::Open(TrayAction::Uninstall)).await
    }

    fn shutdown(
        &self,
        #[zbus(connection)] connection: &Connection,
    ) -> ResponseDispatchNotifier<()> {
        let sender = self.0.clone();
        ResponseDispatchNotifier::followed_by((), connection, async move {
            let _ = sender.send(Request::Shutdown).await;
        })
    }
}

impl DaemonInterface {
    async fn dictation(&self, method: DictationMethod) -> fdo::Result<&'static str> {
        let (reply, response) = oneshot::channel();
        self.send(Request::Dictation(method, reply)).await?;
        response
            .await
            .map_err(|_| shutting_down())?
            .map_err(fdo::Error::Failed)
    }

    async fn send(&self, request: Request) -> fdo::Result<()> {
        self.0.send(request).await.map_err(|_| shutting_down())
    }
}

fn shutting_down() -> fdo::Error {
    fdo::Error::Failed("The Tinaflow daemon is shutting down.".into())
}

pub async fn serve(requests: mpsc::Sender<Request>) -> zbus::Result<Connection> {
    Builder::session()
        .name(SERVICE)
        .serve_at(PATH, DaemonInterface(requests))
        .build()
        .await
}

pub async fn session() -> crate::Result<Connection> {
    Connection::session()
        .await
        .map_err(|error| format!("Could not connect to the D-Bus session bus: {error}").into())
}

pub async fn daemon_pid(connection: &Connection) -> crate::Result<Option<u32>> {
    match DBusProxy::new(connection)
        .await?
        .get_connection_unix_process_id(SERVICE.try_into()?)
        .await
    {
        Ok(pid) => Ok(Some(pid)),
        Err(fdo::Error::NameHasNoOwner(_) | fdo::Error::ServiceUnknown(_)) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

pub async fn stop_daemon() -> crate::Result<()> {
    let connection = match Connection::session().await {
        Ok(connection) => connection,
        Err(zbus::Error::Connection(error, _))
            if error.kind() == io::ErrorKind::NotFound
                && env::var_os("DBUS_SESSION_BUS_ADDRESS").is_none() =>
        {
            return Ok(());
        }
        Err(error) => return Err(error.into()),
    };
    let bus = DBusProxy::new(&connection).await?;
    let owner = match bus.get_name_owner(SERVICE.try_into()?).await {
        Ok(owner) => owner,
        Err(fdo::Error::NameHasNoOwner(_) | fdo::Error::ServiceUnknown(_)) => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    let pid = match bus
        .get_connection_unix_process_id(owner.as_ref().into())
        .await
    {
        Ok(pid) => Pid::from_raw(i32::try_from(pid)?).ok_or("Invalid daemon PID")?,
        Err(fdo::Error::NameHasNoOwner(_) | fdo::Error::ServiceUnknown(_)) => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    let process = match pidfd_open(pid, PidfdFlags::empty()) {
        Ok(process) => process,
        Err(Errno::SRCH) => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    // Check ownership after opening the pidfd to rule out PID reuse during lookup.
    if !bus.name_has_owner(owner.as_ref().into()).await? {
        return Ok(());
    }
    let proxy = Proxy::new(&connection, owner.as_ref(), PATH, SERVICE).await?;
    let reply = timeout(
        SHUTDOWN_REPLY_TIMEOUT,
        proxy.call::<_, _, ()>("Shutdown", &()),
    )
    .await;
    match reply {
        Ok(Ok(())) => {}
        Err(_) => terminate_daemon(&process)?,
        Ok(Err(error)) if shutdown_method_unavailable(&error) => {
            terminate_daemon(&process)?;
        }
        Ok(Err(zbus::Error::FDO(error)))
            if matches!(
                *error,
                fdo::Error::NameHasNoOwner(_)
                    | fdo::Error::ServiceUnknown(_)
                    | fdo::Error::NoReply(_)
            ) => {}
        Ok(Err(error)) => return Err(error.into()),
    }
    timeout(SHUTDOWN_TIMEOUT, wait_for_exit(&process))
        .await
        .map_err(|_| format!("Timed out waiting for the Tinaflow daemon (PID {pid}) to exit."))??;
    Ok(())
}

fn shutdown_method_unavailable(error: &zbus::Error) -> bool {
    matches!(
        error,
        zbus::Error::FDO(error)
            if matches!(**error, fdo::Error::UnknownMethod(_) | fdo::Error::UnknownInterface(_))
    )
}

fn terminate_daemon(process: &OwnedFd) -> rustix::io::Result<()> {
    match pidfd_send_signal(process, Signal::TERM) {
        Ok(()) | Err(Errno::SRCH) => Ok(()),
        Err(error) => Err(error),
    }
}

async fn wait_for_exit(process: &OwnedFd) -> rustix::io::Result<()> {
    let mut fds = [PollFd::new(process, PollFlags::IN)];
    loop {
        match poll(&mut fds, Some(&Timespec::default())) {
            Ok(0) | Err(Errno::INTR) => sleep(Duration::from_millis(50)).await,
            Ok(_) => return Ok(()),
            Err(error) => return Err(error),
        }
    }
}

pub async fn call(method: DictationMethod) -> crate::Result<String> {
    let connection = session().await?;
    let proxy = Proxy::new(&connection, SERVICE, PATH, SERVICE).await?;
    let name = match method {
        DictationMethod::Toggle => "ToggleDictation",
        DictationMethod::Stop => "StopDictation",
        DictationMethod::Status => "Status",
    };
    match proxy.call(name, &()).await {
        Ok(reply) => Ok(reply),
        Err(zbus::Error::FDO(error))
            if matches!(
                *error,
                fdo::Error::ServiceUnknown(_) | fdo::Error::NameHasNoOwner(_)
            ) =>
        {
            Err(
                "The Tinaflow daemon is not running. Run 'tinaflow setup' or 'tinaflow daemon'."
                    .into(),
            )
        }
        Err(error) => Err(error.into()),
    }
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use super::*;

    #[test]
    fn unsupported_shutdown_method_allows_the_legacy_fallback() {
        for error in [
            fdo::Error::UnknownMethod(String::new()),
            fdo::Error::UnknownInterface(String::new()),
        ] {
            assert!(shutdown_method_unavailable(&error.into()));
        }
        for error in [
            fdo::Error::NameHasNoOwner(String::new()),
            fdo::Error::AccessDenied(String::new()),
            fdo::Error::Failed(String::new()),
        ] {
            assert!(!shutdown_method_unavailable(&error.into()));
        }
    }

    #[tokio::test]
    async fn fallback_terminates_only_the_process_bound_to_the_pidfd() {
        use std::os::unix::process::ExitStatusExt;

        let mut child = Command::new("sleep").arg("10").spawn().unwrap();
        let pid = Pid::from_raw(i32::try_from(child.id()).unwrap()).unwrap();
        let process = pidfd_open(pid, PidfdFlags::empty()).unwrap();
        terminate_daemon(&process).unwrap();
        timeout(Duration::from_secs(5), wait_for_exit(&process))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(child.wait().unwrap().signal(), Some(Signal::TERM.as_raw()));
        assert!(terminate_daemon(&process).is_ok());
    }
}
