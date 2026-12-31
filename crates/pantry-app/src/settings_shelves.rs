//! Settings workers ask the daemon to release stores before mutating shelf names.
//! The event loop only handles messages; filesystem work stays on the worker.
use crate::resident::{self, Operation};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock, mpsc},
    time::Duration,
};

type Wake = Arc<dyn Fn() + Send + Sync>;
#[derive(Clone)]
struct Connection {
    id: uuid::Uuid,
    data_home: PathBuf,
    requests: mpsc::Sender<Request>,
    wake: Wake,
}
static CONNECTION: OnceLock<Mutex<Option<Connection>>> = OnceLock::new();

pub enum Request {
    Pause {
        name: String,
        completion: mpsc::Sender<Result<Option<bool>, String>>,
    },
    Resume {
        source: String,
        name: String,
        visible: bool,
    },
    Release {
        name: String,
    },
}

pub struct DaemonBridge {
    pub requests: mpsc::Receiver<Request>,
    id: uuid::Uuid,
}
impl DaemonBridge {
    pub fn install(data_home: PathBuf, wake: Wake) -> Self {
        let (sender, requests) = mpsc::channel();
        let id = uuid::Uuid::new_v4();
        *CONNECTION.get_or_init(Default::default).lock().unwrap() = Some(Connection {
            id,
            data_home,
            requests: sender,
            wake,
        });
        Self { requests, id }
    }
}
impl Drop for DaemonBridge {
    fn drop(&mut self) {
        let mut connection = CONNECTION.get_or_init(Default::default).lock().unwrap();
        if connection
            .as_ref()
            .is_some_and(|connection| connection.id == self.id)
        {
            *connection = None;
        }
    }
}

pub struct Paused {
    connection: Connection,
    pub visible: bool,
    name: String,
    finished: bool,
    running: bool,
}
impl Paused {
    pub fn resume(mut self, name: &str) -> Result<(), String> {
        let request = if self.running {
            Request::Resume {
                source: self.name.clone(),
                name: name.into(),
                visible: self.visible,
            }
        } else {
            Request::Release {
                name: self.name.clone(),
            }
        };
        self.connection.requests.send(request).map_err(|_| {
            "Shelf was saved but its daemon stopped before it could reopen.".to_string()
        })?;
        self.finished = true;
        (self.connection.wake)();
        Ok(())
    }
    pub fn discard(mut self) {
        let _ = self.connection.requests.send(Request::Release {
            name: self.name.clone(),
        });
        self.finished = true;
        (self.connection.wake)();
    }
}
impl Drop for Paused {
    fn drop(&mut self) {
        if !self.finished {
            let request = if self.running {
                Request::Resume {
                    source: self.name.clone(),
                    name: self.name.clone(),
                    visible: self.visible,
                }
            } else {
                Request::Release {
                    name: self.name.clone(),
                }
            };
            let _ = self.connection.requests.send(request);
            (self.connection.wake)();
        }
    }
}

/// None means no matching daemon bridge is installed. A paused reservation
/// also protects unopened shelves until their filesystem operation completes.
pub fn pause(data_home: &Path, name: &str) -> Result<Option<Paused>, String> {
    let connection = CONNECTION
        .get_or_init(Default::default)
        .lock()
        .unwrap()
        .clone();
    let Some(connection) = connection.filter(|connection| connection.data_home == data_home) else {
        return Ok(None);
    };
    let (tx, rx) = mpsc::channel();
    connection
        .requests
        .send(Request::Pause {
            name: name.into(),
            completion: tx,
        })
        .map_err(|_| "The shelf daemon stopped. No shelf data was changed.".to_string())?;
    (connection.wake)();
    let owned = rx
        .recv_timeout(Duration::from_secs(15))
        .map_err(|_| "The shelf did not stop in time. No shelf data was changed.".to_string())??;
    let paused = Paused {
        connection,
        visible: owned.unwrap_or(false),
        name: name.into(),
        finished: false,
        running: owned.is_some(),
    };
    if owned.is_some() {
        return Ok(Some(paused));
    }
    if resident::list()?.iter().any(|running| running == name) {
        return Err("This shelf runs outside the shared daemon. Close that shelf, then retry this action in Settings.".into());
    }
    Ok(Some(paused))
}

pub fn control(operation: Operation, shelf: Option<String>) -> resident::Request {
    resident::Request {
        completion: None,
        operation,
        shelf,
        theme: None,
        view: None,
        paths: Vec::new(),
        text: Vec::new(),
        browser_import: None,
        image_png: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // Each test replaces the process-wide bridge until its worker exits.
    static BRIDGE_TEST: Mutex<()> = Mutex::new(());
    #[test]
    fn busy_shelf_rejection_does_not_start_a_management_operation() {
        let _guard = BRIDGE_TEST.lock().unwrap();
        let root = crate::storage::tests::Directory::new();
        let bridge = DaemonBridge::install(root.0.clone(), Arc::new(|| {}));
        let data = root.0.clone();
        let worker = std::thread::spawn(move || pause(&data, "work").err().unwrap());
        match bridge
            .requests
            .recv_timeout(Duration::from_secs(3))
            .unwrap()
        {
            Request::Pause { completion, .. } => {
                completion.send(Err("Transfer in progress".into())).unwrap()
            }
            _ => panic!("expected pause"),
        }
        assert_eq!(worker.join().unwrap(), "Transfer in progress");
        assert!(matches!(
            bridge.requests.try_recv(),
            Err(mpsc::TryRecvError::Empty)
        ));
    }
    #[test]
    fn management_bridge_retains_visibility_and_resumes_or_releases_on_every_outcome() {
        let _guard = BRIDGE_TEST.lock().unwrap();
        let root = crate::storage::tests::Directory::new();
        let bridge = DaemonBridge::install(root.0.clone(), Arc::new(|| {}));
        let data = root.0.clone();
        let worker = std::thread::spawn(move || {
            let paused = pause(&data, "work").unwrap().unwrap();
            assert!(paused.visible);
            paused.resume("renamed").unwrap();
            let paused = pause(&data, "hidden").unwrap().unwrap();
            assert!(!paused.visible);
            paused.discard();
            let paused = pause(&data, "restore").unwrap().unwrap();
            drop(paused);
        });
        match bridge
            .requests
            .recv_timeout(Duration::from_secs(3))
            .unwrap()
        {
            Request::Pause { name, completion } => {
                assert_eq!(name, "work");
                completion.send(Ok(Some(true))).unwrap();
            }
            _ => panic!("expected pause"),
        }
        match bridge
            .requests
            .recv_timeout(Duration::from_secs(3))
            .unwrap()
        {
            Request::Resume {
                source,
                name,
                visible,
            } => {
                assert_eq!(source, "work");
                assert_eq!(name, "renamed");
                assert!(visible);
            }
            _ => panic!("expected renamed shelf to resume"),
        }
        match bridge
            .requests
            .recv_timeout(Duration::from_secs(3))
            .unwrap()
        {
            Request::Pause { name, completion } => {
                assert_eq!(name, "hidden");
                completion.send(Ok(Some(false))).unwrap();
            }
            _ => panic!("expected hidden pause"),
        }
        match bridge
            .requests
            .recv_timeout(Duration::from_secs(3))
            .unwrap()
        {
            Request::Release { name } => assert_eq!(name, "hidden"),
            _ => panic!("deleted shelf should release without resuming"),
        }
        match bridge
            .requests
            .recv_timeout(Duration::from_secs(3))
            .unwrap()
        {
            Request::Pause { name, completion } => {
                assert_eq!(name, "restore");
                completion.send(Ok(Some(true))).unwrap();
            }
            _ => panic!("expected restore pause"),
        }
        match bridge
            .requests
            .recv_timeout(Duration::from_secs(3))
            .unwrap()
        {
            Request::Resume {
                source,
                name,
                visible,
            } => {
                assert_eq!(source, "restore");
                assert_eq!(name, "restore");
                assert!(visible);
            }
            _ => panic!("uncompleted action should restore original shelf"),
        }
        worker.join().unwrap();
    }
}
