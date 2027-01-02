use tinaflow_tray::TrayAction;
use tokio::sync::{mpsc, oneshot};
use zbus::{
    connection::Builder,
    fdo::{self, DBusProxy},
    Connection, Proxy,
};

const SERVICE: &str = "org.tinaflow.Daemon";
const PATH: &str = "/org/tinaflow/Daemon";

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
