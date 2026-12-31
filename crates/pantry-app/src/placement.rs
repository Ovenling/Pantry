//! Monitor-relative placement; independent of jar contents, history and window size.
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Placement {
    pub version: u32,
    pub monitor: String,
    /// Logical coordinates relative to the monitor, before reserved panel areas.
    /// A center stays stable when Hyprland grows/shrinks a floating shelf.
    pub center: [f64; 2],
}
impl Placement {
    pub fn validate(&self) -> Result<(), String> {
        if self.version != 1
            || self.monitor.is_empty()
            || self.monitor.len() > 256
            || self.monitor.chars().any(char::is_control)
            || self
                .center
                .iter()
                .any(|c| !c.is_finite() || c.abs() > 1_000_000.0)
        {
            return Err("Invalid or unsupported saved window placement.".into());
        }
        Ok(())
    }
}

#[cfg(target_os = "linux")]
#[derive(Clone, Debug, Deserialize)]
pub struct Monitor {
    pub id: i64,
    pub name: String,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub scale: f64,
    pub transform: u32,
    pub reserved: [i32; 4],
    pub focused: bool,
    #[serde(default)]
    pub disabled: bool,
    #[serde(default, rename = "mirrorOf")]
    pub mirror_of: String,
}
#[cfg(target_os = "linux")]
impl Monitor {
    pub fn valid(&self) -> bool {
        self.id >= 0
            && self.id < 1_000_000
            && !self.disabled
            && (self.mirror_of.is_empty() || self.mirror_of == "none")
            && self.scale.is_finite()
            && (0.1..=10.0).contains(&self.scale)
            && (1..=65536).contains(&self.width)
            && (1..=65536).contains(&self.height)
            && self.transform <= 7
            && self.x.unsigned_abs() <= 1_000_000
            && self.y.unsigned_abs() <= 1_000_000
            && !self.name.is_empty()
            && self.name.len() <= 256
            && !self.name.chars().any(char::is_control)
            && self.reserved.iter().all(|v| (0..=65536).contains(v))
    }
    fn area(&self) -> ([f64; 2], [f64; 2]) {
        let (width, height) = if self.transform % 2 == 1 {
            (self.height, self.width)
        } else {
            (self.width, self.height)
        };
        let [left, top, right, bottom] = self.reserved.map(f64::from);
        let origin = [f64::from(self.x) + left, f64::from(self.y) + top];
        let size = [
            ((f64::from(width) / self.scale).round() - left - right).max(0.0),
            ((f64::from(height) / self.scale).round() - top - bottom).max(0.0),
        ];
        (origin, size)
    }
}

#[cfg(target_os = "linux")]
pub fn capture(
    monitors: &[Monitor],
    monitor_id: i64,
    at: [i32; 2],
    size: [i32; 2],
) -> Option<Placement> {
    if size.iter().any(|s| *s <= 0 || *s > 65536) {
        return None;
    }
    let monitor = monitors.iter().find(|m| m.valid() && m.id == monitor_id)?;
    let placement = Placement {
        version: 1,
        monitor: monitor.name.clone(),
        center: [
            f64::from(at[0]) + f64::from(size[0]) / 2.0 - f64::from(monitor.x),
            f64::from(at[1]) + f64::from(size[1]) / 2.0 - f64::from(monitor.y),
        ],
    };
    placement.validate().ok()?;
    Some(placement)
}

#[cfg(target_os = "linux")]
pub fn restore(saved: &Placement, monitors: &[Monitor], size: [i32; 2]) -> Option<(i64, [i32; 2])> {
    saved.validate().ok()?;
    if size.iter().any(|s| *s <= 0 || *s > 65536) {
        return None;
    }
    let monitor = monitors
        .iter()
        .find(|m| m.valid() && m.name == saved.monitor)
        .or_else(|| monitors.iter().find(|m| m.valid() && m.focused))
        .or_else(|| monitors.iter().find(|m| m.valid()))?;
    let (origin, area) = monitor.area();
    if area.iter().any(|s| *s < 1.0) {
        return None;
    }
    let center = [
        f64::from(monitor.x) + saved.center[0],
        f64::from(monitor.y) + saved.center[1],
    ];
    let at = std::array::from_fn(|axis| {
        // If the screen is smaller than Pantry's fixed width, keep the leading
        // board reachable; do not fabricate a resizable window or negative bounds.
        let max = origin[axis] + (area[axis] - f64::from(size[axis])).max(0.0);
        (center[axis] - f64::from(size[axis]) / 2.0)
            .clamp(origin[axis], max)
            .round() as i32
    });
    Some((monitor.id, at))
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    fn monitor(id: i64, name: &str, x: i32) -> Monitor {
        Monitor {
            id,
            name: name.into(),
            x,
            y: 0,
            width: 1920,
            height: 1080,
            scale: 1.0,
            transform: 0,
            reserved: [0, 30, 0, 40],
            focused: id == 0,
            disabled: false,
            mirror_of: "none".into(),
        }
    }
    #[test]
    fn placement_follows_its_monitor_and_keeps_center_when_shelf_height_changes() {
        let mut monitors = vec![monitor(0, "DP-1", 0), monitor(1, "DP-2", 1920)];
        let saved = capture(&monitors, 1, [2200, 200], [720, 456]).unwrap();
        assert_eq!(
            restore(&saved, &monitors, [720, 456]),
            Some((1, [2200, 200]))
        );
        assert_eq!(
            restore(&saved, &monitors, [720, 240]),
            Some((1, [2200, 308]))
        );
        monitors[1].x = -1920;
        assert_eq!(
            restore(&saved, &monitors, [720, 456]),
            Some((1, [-1640, 200]))
        );
    }
    #[test]
    fn missing_outputs_scaling_rotation_and_reserved_areas_keep_boards_reachable() {
        let mut monitors = vec![monitor(0, "DP-1", -1920)];
        let saved = Placement {
            version: 1,
            monitor: "missing".into(),
            center: [9999.0, 9999.0],
        };
        assert_eq!(
            restore(&saved, &monitors, [720, 240]),
            Some((0, [-720, 800]))
        );
        monitors[0].scale = 1.5;
        assert_eq!(
            restore(&saved, &monitors, [720, 240]),
            Some((0, [-1360, 440]))
        );
        monitors[0].transform = 1;
        assert_eq!(
            restore(&saved, &monitors, [720, 240]),
            Some((0, [-1920, 1000]))
        );
        monitors[0].scale = 2.0;
        assert_eq!(restore(&saved, &monitors, [720, 240]).unwrap().1[0], -1920);
        monitors[0].disabled = true;
        assert!(restore(&saved, &monitors, [720, 240]).is_none());
    }
    #[test]
    fn invalid_metadata_never_becomes_a_compositor_command() {
        let mut saved = Placement {
            version: 1,
            monitor: "DP-1".into(),
            center: [0.0, 0.0],
        };
        saved.center[0] = f64::NAN;
        assert!(saved.validate().is_err());
        saved.center[0] = 0.0;
        saved.version = 99;
        assert!(saved.validate().is_err());
        saved.version = 1;
        let mut m = monitor(0, "DP-1", 0);
        m.scale = 0.0;
        assert!(restore(&saved, &[m], [720, 240]).is_none());
    }
}
