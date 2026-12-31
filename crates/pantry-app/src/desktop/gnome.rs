//! Optional GNOME Shell companion; the shelf remains a normal Wayland window
//! when the separately installed extension is unavailable.
use super::{Backend, Snapshot};
use crate::placement::Monitor;
use serde::Deserialize;
use std::{collections::HashSet, future::Future, time::Duration};

const NAME: &str = "ing.ovenl.pantry.gnome";
const PATH: &str = "/ing/ovenl/pantry/gnome";
const TIMEOUT: Duration = Duration::from_millis(500);
const MISSING: &str = "Enable the optional ing.ovenl.pantry GNOME Shell extension for shelf stacking and remembered placement (Home Manager: programs.pantry.gnome.enable = true).";

fn bounded<T>(request: impl Future<Output = Result<T, String>>) -> Result<T, String> {
    futures_lite::future::block_on(futures_lite::future::or(request, async {
        async_io::Timer::after(TIMEOUT).await;
        Err("GNOME shelf integration timed out after 500 ms".into())
    }))
}

struct Gnome {
    connection: zbus::Connection,
    // Pin the connection's real service owner. A later replacement must not
    // inherit the previously issued window capabilities.
    owner: String,
}

pub(super) fn connect() -> Result<Box<dyn super::Backend>, String> {
    let (connection, owner) = bounded(async {
        // This outer deadline includes session-bus socket connection and SASL
        // authentication; method_timeout alone does not cover either.
        let connection = zbus::connection::Builder::session()
            .map_err(|error| format!("GNOME session bus: {error}"))?
            .method_timeout(TIMEOUT)
            .build()
            .await
            .map_err(|error| format!("GNOME session bus: {error}"))?;
        let response = connection
            .call_method(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                Some("org.freedesktop.DBus"),
                "GetNameOwner",
                &(NAME,),
            )
            .await
            .map_err(|_| MISSING.to_string())?;
        let owner: String = response
            .body()
            .deserialize()
            .map_err(|_| "GNOME extension returned an invalid bus owner".to_string())?;
        if !owner.starts_with(':') {
            return Err("GNOME extension returned an invalid unique bus owner".into());
        }
        let response = connection
            .call_method(Some(owner.as_str()), PATH, Some(NAME), "Ping", &())
            .await
            .map_err(|error| format!("GNOME extension: {error}. {MISSING}"))?;
        let version: u32 = response
            .body()
            .deserialize()
            .map_err(|_| "GNOME extension returned an invalid protocol version".to_string())?;
        if version != 1 {
            return Err(
                "GNOME extension protocol version is unsupported; update the Pantry extension"
                    .into(),
            );
        }
        Ok((connection, owner))
    })?;
    Ok(Box::new(Gnome { connection, owner }))
}

impl Backend for Gnome {
    fn snapshot(&mut self, pid: u32, title: &str) -> Result<Option<Snapshot>, String> {
        if pid != std::process::id() {
            return Err("GNOME shelf queries are restricted to the current process".into());
        }
        bounded(async {
            let response = self
                .connection
                .call_method(
                    Some(self.owner.as_str()),
                    PATH,
                    Some(NAME),
                    "Snapshot",
                    &(title,),
                )
                .await
                .map_err(|error| format!("GNOME shelf snapshot: {error}"))?;
            let payload: String = response
                .body()
                .deserialize()
                .map_err(|_| "GNOME extension returned an invalid snapshot".to_string())?;
            parse_snapshot(&payload)
        })
    }

    fn configure(&mut self, id: &str, monitor: i64, at: Option<[i32; 2]>) -> Result<(), String> {
        if !valid_id(id)
            || !(0..1_000_000).contains(&monitor)
            || at.is_some_and(|at| at.iter().any(|axis| axis.unsigned_abs() > 1_000_000))
        {
            return Err("Invalid GNOME shelf capability or placement".into());
        }
        let [x, y] = at.unwrap_or([0, 0]);
        bounded(async {
            let response = self
                .connection
                .call_method(
                    Some(self.owner.as_str()),
                    PATH,
                    Some(NAME),
                    "Configure",
                    &(id, monitor as i32, at.is_some(), x, y),
                )
                .await
                .map_err(|error| format!("GNOME shelf placement: {error}"))?;
            let accepted: bool = response.body().deserialize().map_err(|_| {
                "GNOME extension returned an invalid placement response".to_string()
            })?;
            if accepted {
                Ok(())
            } else {
                Err("GNOME could not configure the native Pantry shelf".into())
            }
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WireSnapshot {
    id: String,
    at: [i32; 2],
    size: [i32; 2],
    monitor: i64,
    monitors: Vec<Monitor>,
}

fn valid_id(id: &str) -> bool {
    uuid::Uuid::parse_str(id).is_ok_and(|uuid| uuid.hyphenated().to_string() == id)
}

fn parse_snapshot(payload: &str) -> Result<Option<Snapshot>, String> {
    if payload.is_empty() {
        return Ok(None);
    }
    if payload.len() > 1024 * 1024 {
        return Err("GNOME snapshot exceeds the response limit".into());
    }
    let window: WireSnapshot = serde_json::from_str(payload)
        .map_err(|_| "GNOME extension returned malformed shelf metadata".to_string())?;
    let mut indices = HashSet::new();
    let mut names = HashSet::new();
    if !valid_id(&window.id)
        || window.at.iter().any(|axis| axis.unsigned_abs() > 1_000_000)
        || window.size.iter().any(|size| !(1..=65536).contains(size))
        || window.monitors.is_empty()
        || window.monitors.len() > 256
        || window.monitors.iter().any(|monitor| {
            !monitor.valid() || !indices.insert(monitor.id) || !names.insert(&monitor.name)
        })
        || !indices.contains(&window.monitor)
    {
        return Err("GNOME extension returned invalid shelf or monitor geometry".into());
    }
    Ok(Some(Snapshot {
        id: window.id,
        at: window.at,
        size: window.size,
        monitor: window.monitor,
        monitors: window.monitors,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn payload() -> serde_json::Value {
        serde_json::json!({
            "id": "11111111-1111-4111-8111-111111111111",
            "at": [-1700, 60], "size": [720, 240], "monitor": 0,
            "monitors": [{"id": 0, "name": "DP-2", "x": -1920, "y": 0,
                "width": 1920, "height": 1080, "scale": 1.0, "transform": 0,
                "reserved": [0, 32, 0, 0], "focused": true,
                "disabled": false, "mirrorOf": "none"}]
        })
    }

    #[test]
    fn a_stalled_bus_request_has_a_bounded_deadline() {
        let error = bounded::<()>(std::future::pending()).unwrap_err();
        assert!(error.contains("timed out"));
    }

    #[test]
    fn locked_or_unmapped_shelves_are_temporary_absence() {
        assert!(parse_snapshot("").unwrap().is_none());
    }

    #[test]
    fn mutter_logical_monitor_geometry_round_trips_saved_placement() {
        let snapshot = parse_snapshot(&payload().to_string()).unwrap().unwrap();
        let saved = crate::placement::capture(
            &snapshot.monitors,
            snapshot.monitor,
            snapshot.at,
            snapshot.size,
        )
        .unwrap();
        assert_eq!(saved.monitor, "DP-2");
        assert_eq!(saved.center, [580.0, 180.0]);
        assert_eq!(
            crate::placement::restore(&saved, &snapshot.monitors, [720, 240]),
            Some((0, [-1700, 60]))
        );
    }

    #[test]
    fn malformed_capabilities_and_invalid_geometry_never_reach_configure() {
        for (field, value) in [
            ("id", serde_json::json!("0x123; activate")),
            (
                "id",
                serde_json::json!("AAAAAAAA-1111-4111-8111-111111111111"),
            ),
            ("at", serde_json::json!([1000001, 0])),
            ("size", serde_json::json!([720, 0])),
            ("monitor", serde_json::json!(20)),
            ("monitors", serde_json::json!([])),
        ] {
            let mut invalid = payload();
            invalid[field] = value;
            assert!(parse_snapshot(&invalid.to_string()).is_err(), "{field}");
        }
        let mut invalid = payload();
        invalid["monitors"][0]["scale"] = serde_json::json!(0);
        assert!(parse_snapshot(&invalid.to_string()).is_err());
        let mut invalid = payload();
        let duplicated = invalid["monitors"][0].clone();
        invalid["monitors"].as_array_mut().unwrap().push(duplicated);
        assert!(parse_snapshot(&invalid.to_string()).is_err());
        assert!(parse_snapshot(&" ".repeat(1024 * 1024 + 1)).is_err());
    }
}
