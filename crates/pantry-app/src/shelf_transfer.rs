//! Transfers save the destination before removing any source entries.
use crate::session::{Client, Command, Import};
use pantry_core::Item;
use std::sync::{Arc, mpsc};
use std::time::Duration;

pub type Wake = Arc<dyn Fn() + Send + Sync>;
pub type Outcome = Result<(), String>;

pub struct Request {
    pub destination: String,
    pub items: Vec<Item>,
    pub move_items: bool,
    pub completion: mpsc::Sender<Outcome>,
}

fn perform(source: &Client, destination: &Client, items: Vec<Item>, moving: bool) -> Outcome {
    if items.is_empty() || items.len() > pantry_core::MAX_IMPORT_ITEMS {
        return Err(format!(
            "Select between 1 and {} items per transfer.",
            pantry_core::MAX_IMPORT_ITEMS
        ));
    }
    let contents = items.iter().map(|item| item.content.clone()).collect();
    destination.submit_confirmed(Command::Import(Import::Contents(contents)), Arc::new(|| {}))?
        .recv_timeout(Duration::from_secs(30))
        .map_err(|_| "Destination save was not confirmed. Source items were kept; check the destination before retrying.".to_string())?
        .map_err(|error| format!("Destination save was not confirmed: {error}. Source items were kept."))?;
    if moving {
        let removal = source
            .submit_confirmed(Command::RemoveTransferred(items), Arc::new(|| {}))
            .and_then(|receiver| {
                receiver
                    .recv_timeout(Duration::from_secs(30))
                    .map_err(|_| {
                        "Source removal was not confirmed; check both shelves before retrying."
                            .to_string()
                    })?
            });
        removal.map_err(|error| format!("Items were copied to the destination, but source removal could not be completed: {error}"))?;
    }
    Ok(())
}

pub struct Running {
    pub source: String,
    pub destination: String,
    done: mpsc::Receiver<()>,
}

impl Running {
    pub fn finished(&self) -> bool {
        !matches!(self.done.try_recv(), Err(mpsc::TryRecvError::Empty))
    }
    pub fn contains(&self, name: &str) -> bool {
        self.source == name || self.destination == name
    }
}

pub fn start(
    source_name: String,
    source: Client,
    destination: Client,
    request: Request,
    notifications: crate::notifications::Notifier,
    wake: Wake,
) -> Running {
    let (done, receiver) = mpsc::channel();
    let failure = request.completion.clone();
    let repaint = wake.clone();
    let notices = notifications.clone();
    let destination_name = request.destination.clone();
    let spawned = std::thread::Builder::new()
        .name("pantry-shelf-transfer".into())
        .spawn(move || {
            let result = perform(&source, &destination, request.items, request.move_items);
            if let Err(error) = &result {
                notices.report(crate::notifications::Problem::Transfer, error);
            }
            let _ = request.completion.send(result);
            let _ = done.send(());
            repaint();
        });
    if let Err(error) = spawned {
        let error = format!("Could not start shelf transfer: {error}");
        notifications.report(crate::notifications::Problem::Transfer, &error);
        let _ = failure.send(Err(error));
        wake();
    }
    Running {
        source: source_name,
        destination: destination_name,
        done: receiver,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        config::GlobalConfig,
        notifications::Notifier,
        session::Session,
        storage::{Store, tests::Directory},
    };
    use pantry_core::{Content, history::History};
    use std::{
        fs,
        time::{Duration, Instant},
    };

    fn ready(session: &Session) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while session.client.busy() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn shelf(root: &Directory, name: &str, contents: &[&str]) -> (Session, Vec<Item>) {
        let (store, _) = Store::open(&root.0, name).unwrap();
        let mut history = History::default();
        let items: Vec<_> = contents
            .iter()
            .map(|s| Item::new(Content::text(*s).unwrap()))
            .collect();
        history.insert(items.clone()).unwrap();
        store.save(&history).unwrap();
        let session = Session::start(
            store,
            history,
            Arc::new(|| {}),
            Notifier::default(),
            GlobalConfig::default(),
        )
        .unwrap();
        ready(&session);
        session.client.take();
        (session, items)
    }

    fn saved_count(root: &Directory, name: &str) -> usize {
        let bytes = fs::read(
            root.0
                .join(crate::APP_DIRECTORY)
                .join(name)
                .join("manifest.json"),
        )
        .unwrap();
        serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["items"]
            .as_array()
            .unwrap()
            .len()
    }

    #[test]
    fn copy_keeps_source_and_move_commits_destination_first() {
        let root = Directory::new();
        let (source, items) = shelf(&root, "source", &["one", "two"]);
        let (destination, _) = shelf(&root, "target", &[]);
        perform(&source.client, &destination.client, items.clone(), false).unwrap();
        assert_eq!(saved_count(&root, "source"), 2);
        assert_eq!(saved_count(&root, "target"), 2);
        perform(&source.client, &destination.client, items, true).unwrap();
        assert_eq!(saved_count(&root, "source"), 0);
        assert_eq!(saved_count(&root, "target"), 4);
        source.client.submit(Command::Undo).unwrap();
        ready(&source);
        assert_eq!(saved_count(&root, "source"), 2);
    }

    #[test]
    fn destination_failure_leaves_source_and_its_undo_unchanged() {
        let root = Directory::new();
        let (source, items) = shelf(&root, "source", &["keep me"]);
        let (destination, _) = shelf(&root, "target", &[]);
        let manifest = root.0.join("ing.ovenl.pantry/target/manifest.json");
        fs::remove_file(&manifest).unwrap();
        fs::create_dir(&manifest).unwrap();
        assert!(perform(&source.client, &destination.client, items, true).is_err());
        assert_eq!(saved_count(&root, "source"), 1);
        assert!(source.client.take().snapshot.is_none());
    }

    #[test]
    fn source_failure_retains_a_committed_destination_copy() {
        let root = Directory::new();
        let (source, items) = shelf(&root, "source", &["keep me"]);
        let (destination, _) = shelf(&root, "target", &[]);
        let manifest = root.0.join("ing.ovenl.pantry/source/manifest.json");
        let backup = manifest.with_extension("backup");
        fs::rename(&manifest, &backup).unwrap();
        fs::create_dir(&manifest).unwrap();
        let error = perform(&source.client, &destination.client, items, true).unwrap_err();
        assert!(
            error.contains("copied"),
            "must explain the partial copy: {error}"
        );
        assert_eq!(saved_count(&root, "target"), 1);
        assert!(source.client.take().snapshot.is_none());
        fs::remove_dir(&manifest).unwrap();
        fs::rename(backup, manifest).unwrap();
        assert_eq!(saved_count(&root, "source"), 1);
    }
}
