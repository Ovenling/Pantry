//! Shelf layouts, item gestures, and motion.
#![forbid(unsafe_code)]
mod context_menu;
#[cfg(test)]
mod context_menu_tests;
mod drop_position;
mod emoji;
mod find;
mod fonts;
mod grouping;
mod labels;
mod mesh;
mod motion;
mod plain;
mod preview_filter;
mod settings;
mod theme;
mod tile_paint;
mod twemoji;
pub use fonts::ensure_text as ensure_text_fonts;
#[cfg(windows)]
pub use fonts::windows_fonts;
pub use grouping::{GroupOrder, ShelfGrouping};
pub use theme::{Palette, Theme};
pub use tile_paint::swatch;

use egui::{Color32, Pos2, Rect, Sense, Vec2};
use mesh::Pose;
use motion::{Tween, copy_pulse};
use pantry_core::{GroupColor, InsertionAnchor, Item, ItemKind};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};
use uuid::Uuid;

pub const PLAIN_WINDOW_SIZE: [f32; 2] = plain::WINDOW_SIZE;
pub const PLAIN_MIN_SIZE: [f32; 2] = plain::MIN_SIZE;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ViewMode {
    Squares,
    Rows,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CloseButtonPosition {
    Left,
    #[default]
    Right,
}

impl CloseButtonPosition {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BehaviorSettings {
    pub animate_shelf: bool,
    pub animate_items: bool,
    pub allow_rows: bool,
    pub allow_squares: bool,
    pub rolling_pin: bool,
}

impl Default for BehaviorSettings {
    fn default() -> Self {
        Self {
            animate_shelf: true,
            animate_items: true,
            allow_rows: true,
            allow_squares: true,
            rolling_pin: false,
        }
    }
}

impl BehaviorSettings {
    pub fn validate(self) -> Result<Self, String> {
        if !self.allow_rows && !self.allow_squares {
            return Err(
                "At least one of view.allow_rows or view.allow_squares must be true.".into(),
            );
        }
        Ok(self)
    }

    pub fn constrain_mode(self, mode: ViewMode) -> ViewMode {
        match mode {
            ViewMode::Rows if !self.allow_rows => ViewMode::Squares,
            ViewMode::Squares if !self.allow_squares => ViewMode::Rows,
            _ => mode,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewSettings {
    pub mode: ViewMode,
    pub grouping: ShelfGrouping,
    pub group_order: GroupOrder,
    pub square_size: f32,
    pub row_width: f32,
    pub hide_shelf_name: bool,
    pub show_close_button: bool,
    pub close_button_position: CloseButtonPosition,
}

impl Default for ViewSettings {
    fn default() -> Self {
        Self {
            mode: ViewMode::Squares,
            grouping: ShelfGrouping::Flat,
            group_order: GroupOrder::default(),
            square_size: plain::DEFAULT_SQUARE_EDGE,
            row_width: plain::DEFAULT_ROW_WIDTH,
            hide_shelf_name: false,
            show_close_button: true,
            close_button_position: CloseButtonPosition::default(),
        }
    }
}

impl ViewSettings {
    pub fn validate(self) -> Result<Self, String> {
        if !self.square_size.is_finite()
            || !(plain::MIN_SQUARE_EDGE..=plain::MAX_SQUARE_EDGE).contains(&self.square_size)
        {
            return Err("Square size must be between 64 and 256.".into());
        }
        if !self.row_width.is_finite()
            || !(plain::MIN_ROW_WIDTH..=plain::MAX_ROW_WIDTH).contains(&self.row_width)
        {
            return Err("Row width must be between 160 and 320.".into());
        }
        self.group_order.validate()?;
        Ok(self)
    }
}

/// Called on the preview worker, retaining the existing premultiplied Lanczos filter.
pub fn filter_preview(image: egui::ColorImage, edge: u32) -> egui::ColorImage {
    let width = (edge as f32 * image.size[0] as f32 / image.size[0].max(image.size[1]) as f32)
        .floor()
        .max(1.0) as u32;
    preview_filter::filtered(&image, width)
}

/// Display-only emoji pixels, prepared on the existing bounded preview worker.
pub fn emoji_preview(content: &pantry_core::Content, edge: u32) -> Option<egui::ColorImage> {
    emoji::preview(content, edge)
}

pub fn emoji_name(content: &pantry_core::Content) -> Option<&'static str> {
    labels::single_emoji(content).map(|emoji| emoji.name())
}

/// Rasterize a bundled 24-point Lucide icon at 4x for tinting by the shelf theme.
pub fn lucide_icon(ctx: &egui::Context, name: &str, svg: &str) -> egui::TextureHandle {
    let svg = svg.replace("currentColor", "white");
    let tree = resvg::usvg::Tree::from_str(&svg, &resvg::usvg::Options::default())
        .expect("bundled Lucide icon");
    let mut pixels = resvg::tiny_skia::Pixmap::new(96, 96).unwrap();
    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::from_scale(4.0, 4.0),
        &mut pixels.as_mut(),
    );
    ctx.load_texture(
        name,
        egui::ColorImage::from_rgba_premultiplied([96, 96], pixels.data()),
        egui::TextureOptions::LINEAR,
    )
}

fn bucket_preview_edge(desired: f32) -> u32 {
    // Stable sizes avoid regenerating a thumbnail on every zoom frame.
    let edge = desired.ceil().clamp(1.0, 512.0) as u32;
    edge.next_power_of_two().min(512)
}
const INK: Color32 = Color32::from_rgb(55, 42, 33);
const UV: Rect = Rect::from_min_max(Pos2::ZERO, egui::pos2(1.0, 1.0));
const REMOVE_TIME: f64 = 0.22;

pub enum Action {
    Paste,
    PastePlain,
    Copy(Uuid),
    CopyMany(Vec<Uuid>),
    QuickLook(Uuid),
    TransferMany { ids: Vec<Uuid>, move_items: bool },
    LocateReplacement(Uuid),
    EditFileExtension(Uuid),
    UseAsText(Uuid),
    DownloadImage(Uuid),
    UseAsLink(Uuid),
    PinViaRollingPin(Uuid),
    Drag(Uuid),
    Remove(Uuid),
    RemoveMany(Vec<Uuid>),
    ReorderMany(Vec<Uuid>, usize),
    SetGroupColor(Vec<Uuid>, Option<GroupColor>),
    DragMany(Vec<Uuid>),
    Undo,
    Redo,
    NewPantry,
    DeletePantry,
    Hide,
    Reorder(Uuid, usize),
    Hidden,
}

pub use context_menu::can_pin_via_rolling_pin;

/// Quick Look toggles on a new press, even when Space is held long enough to repeat.
pub fn consume_quick_look_key(ctx: &egui::Context) -> bool {
    ctx.input_mut(|input| {
        let mut pressed = false;
        input.events.retain(|event| {
            if let egui::Event::Key {
                key: egui::Key::Space,
                pressed: true,
                repeat,
                modifiers,
                ..
            } = event
                && *modifiers == egui::Modifiers::NONE
            {
                pressed |= !repeat;
                return false;
            }
            true
        });
        pressed
    })
}

struct Jar {
    title: String,
    reference_path: Option<String>,
    label: labels::Label,
    fonts_checked: bool,
    kind: ItemKind,
    swatch: Option<Color32>,
    group_color: Option<GroupColor>,
    index: usize,
    alive: bool,
    row: usize,
    plain_x: Tween,
    plain_y: Tween,
    presence: Tween,
    hover: Tween,
    active: Tween,
    drag: Tween,
    copied: Option<f64>,
    offset_x: Tween,
    offset_y: Tween,
}
impl Jar {
    fn settle(&mut self) {
        for tween in [
            &mut self.plain_x,
            &mut self.plain_y,
            &mut self.presence,
            &mut self.hover,
            &mut self.active,
            &mut self.drag,
            &mut self.offset_x,
            &mut self.offset_y,
        ] {
            tween.settle();
        }
        self.copied = None;
    }
    fn new(item: &Item, index: usize, _now: f64, appear: bool) -> Self {
        let presence = Tween::fixed(if appear { 0.0 } else { 1.0 });
        Self {
            title: item.title.clone(),
            reference_path: match &item.content {
                pantry_core::Content::Reference { path, .. } => {
                    Some(path.to_string_lossy().into_owned())
                }
                _ => None,
            },
            label: labels::Label::new(item),
            fonts_checked: false,
            kind: item.content.kind(),
            swatch: tile_paint::swatch(&item.content),
            group_color: item.group_color,
            index,
            alive: true,
            row: 0,
            plain_x: Tween::fixed(0.0),
            plain_y: Tween::fixed(0.0),
            presence,
            hover: Tween::fixed(0.0),
            active: Tween::fixed(0.0),
            drag: Tween::fixed(0.0),
            copied: None,
            offset_x: Tween::fixed(0.0),
            offset_y: Tween::fixed(0.0),
        }
    }
    fn kind_label(&self) -> &str {
        if self.swatch.is_some() {
            "Color"
        } else {
            &self.label.lid
        }
    }
    fn moving(&self, now: f64) -> bool {
        [
            self.plain_x,
            self.plain_y,
            self.presence,
            self.hover,
            self.active,
            self.drag,
            self.offset_x,
            self.offset_y,
        ]
        .into_iter()
        .any(|t| t.moving(now))
            || self.drag.value(now) > 0.001
            || self.copied.is_some_and(|t| now - t < 0.65)
    }
}

pub struct ShelfView {
    pub selected: Option<Uuid>,
    selection: HashSet<Uuid>,
    unavailable_references: HashSet<Uuid>,
    downloading_image: Option<Uuid>,
    marquee: Option<(Pos2, HashSet<Uuid>)>,
    square_edge: Tween,
    row_width: f32,
    hide_shelf_name: bool,
    show_close_button: bool,
    close_button_position: CloseButtonPosition,
    compact: bool,
    behavior: BehaviorSettings,
    theme: Theme,
    grid: plain::Grid,
    grouping: ShelfGrouping,
    group_order: GroupOrder,
    grouped_layout: Option<grouping::Layout>,
    section_drag: Option<grouping::SectionKind>,
    columns: usize,
    layout_initialized: bool,
    previews: HashMap<Uuid, Preview>,
    preview_ids: Vec<Uuid>,
    visible_previews: usize,
    preview_edge: u32,
    jars: HashMap<Uuid, Jar>,
    label_ids: Vec<Uuid>,
    scroll: Tween,
    reveal_selected: bool,
    find: find::Find,
    dragging: Option<Uuid>,
    returning: Option<Uuid>,
    fade: Tween,
    drag_origin: Option<Pos2>,
    color_drag_items: HashSet<Uuid>,
    drag_scroll: f32,
    native_drag: bool,
    rendered_scroll: f32,
    drop_hover: Option<Pos2>,
    drop_layout: drop_position::Layout,
    can_undo: bool,
    can_redo: bool,
    confirm_delete: bool,
    delete_icon: Option<egui::TextureHandle>,
}
struct Preview {
    texture: Option<egui::TextureHandle>,
    blurred: Option<egui::TextureHandle>,
    edge: u32,
    revision: u64,
    audio_cover: bool,
}
impl Preview {
    fn bytes(&self) -> usize {
        self.texture
            .iter()
            .chain(self.blurred.iter())
            .map(|texture| texture.size().iter().product::<usize>() * 4)
            .sum()
    }
}
pub struct ViewData<'a> {
    pub items: &'a [Item],
    pub name: &'a str,
    pub drag_ready: bool,
    pub visible: bool,
}

/// Resolve fonts before starting the resident event loop, so an empty font
/// installation produces a startup error instead of repeated window retries.
pub fn prepare_fonts() -> Result<(), String> {
    fonts::prepare()
}

pub fn configure(ctx: &egui::Context) -> Result<(), String> {
    ctx.set_theme(egui::Theme::Light);
    ctx.style_mut_of(egui::Theme::Light, |style| {
        style.visuals.override_text_color = Some(INK);
        style.visuals.panel_fill = Color32::TRANSPARENT;
        style.interaction.selectable_labels = false;
    });
    fonts::configure(ctx)
}

/// An ordinary opaque settings interface, independent of the shelf palette.
pub fn configure_settings(ctx: &egui::Context) -> Result<(), String> {
    ctx.options_mut(|options| {
        options.theme_preference = egui::ThemePreference::System;
        options.fallback_theme = egui::Theme::Light;
    });
    settings::configure(ctx);
    fonts::configure_settings(ctx)
}

impl ShelfView {
    pub fn new(theme: Theme) -> Self {
        let grid = plain::Grid::new(PLAIN_WINDOW_SIZE[0]);
        Self {
            selected: None,
            selection: HashSet::new(),
            unavailable_references: HashSet::new(),
            downloading_image: None,
            marquee: None,
            square_edge: Tween::fixed(plain::DEFAULT_SQUARE_EDGE),
            row_width: plain::DEFAULT_ROW_WIDTH,
            hide_shelf_name: false,
            show_close_button: true,
            close_button_position: CloseButtonPosition::default(),
            compact: false,
            behavior: BehaviorSettings::default(),
            theme,
            grid,
            grouping: ShelfGrouping::Flat,
            group_order: GroupOrder::default(),
            grouped_layout: None,
            section_drag: None,
            columns: grid.columns,
            layout_initialized: false,
            previews: HashMap::new(),
            preview_ids: Vec::new(),
            visible_previews: 0,
            preview_edge: 0,
            jars: HashMap::new(),
            label_ids: Vec::new(),
            scroll: Tween::fixed(0.0),
            reveal_selected: false,
            find: find::Find::default(),
            dragging: None,
            returning: None,
            fade: Tween::fixed(0.0),
            drag_origin: None,
            color_drag_items: HashSet::new(),
            drag_scroll: 0.0,
            native_drag: false,
            rendered_scroll: 0.0,
            drop_hover: None,
            drop_layout: drop_position::Layout::default(),
            can_undo: false,
            can_redo: false,
            confirm_delete: false,
            delete_icon: None,
        }
    }
    pub fn theme(&self) -> Theme {
        self.theme
    }
    pub fn set_history_availability(&mut self, undo: bool, redo: bool) {
        self.can_undo = undo;
        self.can_redo = redo;
    }
    pub fn view_settings(&self) -> ViewSettings {
        ViewSettings {
            mode: if self.compact {
                ViewMode::Rows
            } else {
                ViewMode::Squares
            },
            grouping: self.grouping,
            group_order: self.group_order,
            square_size: self.square_edge.target,
            row_width: self.row_width,
            hide_shelf_name: self.hide_shelf_name,
            show_close_button: self.show_close_button,
            close_button_position: self.close_button_position,
        }
    }
    pub fn set_behavior(&mut self, behavior: BehaviorSettings) {
        self.behavior = behavior;
        self.compact = behavior.constrain_mode(if self.compact {
            ViewMode::Rows
        } else {
            ViewMode::Squares
        }) == ViewMode::Rows;
        self.layout_initialized = false;
    }
    pub fn set_view_settings(&mut self, settings: ViewSettings) {
        self.set_grouping(settings.grouping);
        self.group_order = settings.group_order.validate().unwrap_or_default();
        self.section_drag = None;
        self.square_edge = Tween::fixed(settings.square_size);
        self.row_width = settings.row_width;
        self.hide_shelf_name = settings.hide_shelf_name;
        self.show_close_button = settings.show_close_button;
        self.close_button_position = settings.close_button_position;
        self.compact = self.behavior.constrain_mode(settings.mode) == ViewMode::Rows;
        self.layout_initialized = false;
        self.scroll = Tween::fixed(0.0);
    }
    fn set_grouping(&mut self, grouping: ShelfGrouping) {
        if self.grouping != grouping {
            self.grouping = grouping;
            self.grouped_layout = None;
            self.section_drag = None;
            self.drop_layout.reset(self.compact);
            self.layout_initialized = false;
            self.scroll = Tween::fixed(0.0);
            self.reveal_selected = true;
            self.marquee = None;
            if self.drag_origin.is_some() {
                self.drag(None);
            }
        }
    }
    /// Swap the color palette without changing the shelf’s layout or item state.
    pub fn set_theme(&mut self, theme: Theme) {
        self.theme = theme;
    }
    /// Recreating the renderer is not an item insertion; retain a settled layout.
    pub fn restore(&mut self, items: &[Item]) {
        self.layout_initialized = false;
        self.jars = items
            .iter()
            .enumerate()
            .map(|(i, item)| (item.id, Jar::new(item, i, 0.0, false)))
            .collect();
        self.label_ids.clear();
        self.update_labels(items);
    }
    pub fn select(&mut self, item: &Item) {
        self.selection.clear();
        self.selection.insert(item.id);
        self.selected = Some(item.id);
        self.reveal_selected = true;
    }
    pub fn selection_in_order(&self, items: &[Item]) -> Vec<Uuid> {
        items
            .iter()
            .filter(|item| self.selection.contains(&item.id))
            .map(|item| item.id)
            .collect()
    }
    pub fn copy_action(&self, items: &[Item]) -> Option<Action> {
        let ids = self.selection_in_order(items);
        match ids.as_slice() {
            [] => None,
            [id] => Some(Action::Copy(*id)),
            _ => Some(Action::CopyMany(ids)),
        }
    }
    pub fn set_reference_unavailable(&mut self, id: Uuid, unavailable: bool) {
        if unavailable {
            self.unavailable_references.insert(id);
        } else {
            self.unavailable_references.remove(&id);
        }
    }
    pub fn set_downloading_image(&mut self, id: Option<Uuid>) {
        self.downloading_image = id;
    }
    pub fn replace_selection(&mut self, previous: Uuid, replacement: Uuid) {
        if self.selection.remove(&previous) {
            self.selection.insert(replacement);
        }
        if self.selected == Some(previous) {
            self.selected = Some(replacement);
        }
    }
    fn select_all(&mut self, items: &[Item]) {
        self.selection = items.iter().map(|item| item.id).collect();
        self.selected = self
            .selected
            .filter(|id| self.selection.contains(id))
            .or_else(|| items.first().map(|item| item.id));
        self.reveal_selected = false;
    }
    fn invert_selection(&mut self, items: &[Item]) {
        for item in items {
            if !self.selection.insert(item.id) {
                self.selection.remove(&item.id);
            }
        }
        self.selected = self
            .selected
            .filter(|id| self.selection.contains(id))
            .or_else(|| {
                items
                    .iter()
                    .find(|item| self.selection.contains(&item.id))
                    .map(|item| item.id)
            });
        self.reveal_selected = false;
    }
    pub fn restore_selection(&mut self, ids: &[Uuid], anchor: Option<Uuid>) {
        self.selection = ids.iter().copied().collect();
        self.selected = anchor
            .filter(|id| self.selection.contains(id))
            .or_else(|| ids.last().copied());
        self.reveal_selected = self.selected.is_some();
    }
    fn zoom_by(&mut self, wheel: f32, now: f64) {
        if self.compact {
            if self.behavior.allow_squares && wheel > 0.0 && self.row_width >= plain::MAX_ROW_WIDTH
            {
                self.compact = false;
                self.square_edge = Tween::fixed(plain::MIN_SQUARE_EDGE);
                self.layout_initialized = false;
                self.scroll = Tween::fixed(0.0);
                self.reveal_selected = true;
            } else {
                self.row_width = (self.row_width + wheel * 2.0)
                    .clamp(plain::MIN_ROW_WIDTH, plain::MAX_ROW_WIDTH);
                self.reveal_selected = true;
            }
            return;
        }
        if wheel < 0.0
            && self.behavior.allow_rows
            && self.square_edge.target <= plain::MIN_SQUARE_EDGE
            && !self.square_edge.moving(now)
        {
            self.compact = true;
            self.layout_initialized = false;
            self.scroll = Tween::fixed(0.0);
            self.reveal_selected = true;
            return;
        }
        self.square_edge.retarget_linear(
            (self.square_edge.target + wheel * 0.8)
                .clamp(plain::MIN_SQUARE_EDGE, plain::MAX_SQUARE_EDGE),
            now,
            if self.behavior.animate_items {
                0.10
            } else {
                0.0
            },
        );
        self.reveal_selected = true;
    }
    pub fn preview_demand(&self) -> (&[Uuid], usize, u32, u32) {
        let audio_width = if self.grid.compact {
            ((self.row_width / 32.0).round() * 32.0).clamp(160.0, 320.0) as u32 * 2
        } else {
            0
        };
        (
            &self.preview_ids,
            self.visible_previews,
            self.preview_edge,
            audio_width,
        )
    }
    pub fn needs_preview(&self, id: Uuid, edge: u32, revision: u64) -> bool {
        self.previews
            .get(&id)
            .is_none_or(|p| p.edge != edge || p.revision != revision)
    }
    pub fn set_preview(
        &mut self,
        ctx: &egui::Context,
        id: Uuid,
        edge: u32,
        revision: u64,
        image: Option<Arc<egui::ColorImage>>,
    ) {
        self.set_preview_with_info(ctx, id, edge, revision, image, false);
    }
    pub fn set_preview_with_info(
        &mut self,
        ctx: &egui::Context,
        id: Uuid,
        edge: u32,
        revision: u64,
        image: Option<Arc<egui::ColorImage>>,
        audio_cover: bool,
    ) {
        self.previews.remove(&id);
        // A small, premultiplied blur is uploaded once per preview revision.
        // It uses the same crop as the original and participates in the GPU budget.
        let blurred = image
            .as_ref()
            .filter(|_| {
                self.jars
                    .get(&id)
                    .is_none_or(|jar| jar.kind != ItemKind::Link)
            })
            .map(|image| plain::blur_preview(image));
        self.previews.insert(
            id,
            Preview {
                blurred: blurred.map(|image| {
                    ctx.load_texture(
                        format!("preview-blur-{id}"),
                        image,
                        egui::TextureOptions::LINEAR,
                    )
                }),
                texture: image.map(|image| {
                    ctx.load_texture(format!("preview-{id}"), image, egui::TextureOptions::LINEAR)
                }),
                edge,
                revision,
                audio_cover,
            },
        );
        self.preview_stats();
        ctx.request_repaint();
    }
    pub fn release_renderer(&mut self) {
        self.previews.clear();
        self.preview_ids.clear();
        self.visible_previews = 0;
        self.preview_stats();
    }
    fn preview_stats(&self) {
        if std::env::var_os("PANTRY_PREVIEW_STATS").is_some() {
            eprintln!(
                "pantry: Preview textures: {} bytes, {} entries.",
                self.previews.values().map(Preview::bytes).sum::<usize>(),
                self.previews.len()
            );
        }
    }
    pub fn remove(&mut self, id: Uuid) {
        // Keep the visual snapshot/texture until the departure animation ends.
        self.selection.remove(&id);
        if self.selected == Some(id) {
            self.selected = self.selection.iter().next().copied();
        }
        if self.dragging == Some(id) {
            self.drag(None);
        }
        if self.returning == Some(id) {
            self.returning = None;
        }
    }
    pub fn copied(&mut self, id: Uuid, now: f64) {
        if let Some(jar) = self.jars.get_mut(&id).filter(|j| j.alive) {
            jar.copied = Some(now);
        }
    }
    pub fn drag(&mut self, id: Option<Uuid>) {
        if id.is_none() {
            self.returning = self.dragging;
        } else {
            self.returning = None;
        }
        self.dragging = id;
        self.native_drag = id.is_some();
        self.color_drag_items.clear();
        if id.is_none() {
            self.drag_origin = None;
        }
    }
    pub fn native_finished(&mut self) {
        if self.native_drag {
            self.drag(None);
        }
    }
    pub fn set_drop_hover(&mut self, position: Option<Pos2>) {
        self.drop_hover = position;
    }
    pub fn drop_anchor(&self, position: Pos2) -> Option<InsertionAnchor> {
        self.drop_layout
            .target(position)
            .map(|target| target.anchor)
    }
    pub fn sort_at(&self, id: Uuid, position: Pos2, count: usize) -> Action {
        let position = position
            + if self.grid.compact {
                egui::vec2(self.rendered_scroll, 0.0)
            } else {
                egui::vec2(0.0, self.rendered_scroll)
            };
        Action::Reorder(
            id,
            self.grid.index_at(position).min(count.saturating_sub(1)),
        )
    }

    fn update_labels(&mut self, items: &[Item]) {
        if self
            .label_ids
            .iter()
            .copied()
            .eq(items.iter().map(|i| i.id))
        {
            return;
        }
        for (id, label) in labels::for_items(items) {
            if let Some(jar) = self.jars.get_mut(&id)
                && jar.label != label
            {
                jar.label = label;
                jar.fonts_checked = false;
            }
        }
        self.label_ids = items.iter().map(|i| i.id).collect();
    }

    fn sync(&mut self, items: &[Item], now: f64) {
        if !self.behavior.animate_items {
            for jar in self.jars.values_mut() {
                jar.settle();
            }
        }
        let live: HashSet<_> = items.iter().map(|i| i.id).collect();
        if self.drag_origin.is_some() && self.dragging.is_some_and(|id| !live.contains(&id)) {
            self.drag(None);
        }
        for (id, jar) in &mut self.jars {
            if !live.contains(id) {
                jar.alive = false;
                if self.compact {
                    // Row reflow occupies the vacated cell immediately. Keeping
                    // a departing card there briefly draws two cards on top of
                    // each other and looks like a flash.
                    jar.presence = Tween::fixed(0.0);
                } else {
                    jar.presence.to(0.0, now, 0.0, REMOVE_TIME);
                }
            } else {
                // Undo can restore the same jar before its departure finishes.
                // Retain its current pose; sync below reverses the presence tween.
                jar.alive = true;
            }
        }
        self.selection.retain(|id| live.contains(id));
        self.unavailable_references.retain(|id| live.contains(id));
        if self.selected.is_some_and(|id| !live.contains(&id)) {
            self.selected = self.selection.iter().next().copied();
        }
        self.jars.retain(|id, jar| {
            let keep = jar.alive || jar.presence.moving(now);
            if !keep {
                self.previews.remove(id);
            }
            keep
        });
        for (index, item) in items.iter().enumerate() {
            let (column, row) = self.grid.position(index);
            let tile = self.grouped_layout.as_ref().map_or_else(
                || self.grid.rect(column as f32, row as f32),
                |layout| layout.rect(index),
            );
            let jar = self.jars.entry(item.id).or_insert_with(|| {
                let mut jar = Jar::new(item, index, now, true);
                jar.row = row;
                jar.plain_x = Tween::fixed(tile.min.x);
                jar.plain_y = Tween::fixed(tile.min.y);
                jar
            });
            jar.index = index;
            jar.group_color = item.group_color;
            if self.grouped_layout.is_some()
                && self.selected == Some(item.id)
                && (jar.plain_x.target != tile.min.x || jar.plain_y.target != tile.min.y)
            {
                self.reveal_selected = true;
            }
            // Pixel positions retain their meaning when resizing changes
            // the number of rows or columns. Grid indices do not.
            if self.layout_initialized {
                jar.plain_x.retarget_linear(tile.min.x, now, 0.12);
                jar.plain_y.retarget_linear(tile.min.y, now, 0.12);
            } else {
                jar.plain_x = Tween::fixed(tile.min.x);
                jar.plain_y = Tween::fixed(tile.min.y);
            }
            jar.row = row;
        }
        if !self.behavior.animate_items {
            for jar in self.jars.values_mut() {
                jar.settle();
            }
        }
        self.update_labels(items);
        for jar in self.jars.values_mut().filter(|jar| jar.alive) {
            jar.presence.to(1.0, now, 0.0, 0.28);
        }
    }

    pub fn delete_confirmation_open(&self) -> bool {
        self.confirm_delete
    }

    /// Resolve Find before the native host dispatches shelf keyboard shortcuts.
    pub fn prepare_find(&mut self, ctx: &egui::Context) -> Option<egui::Id> {
        if self.confirm_delete || egui::Popup::is_any_open(ctx) {
            return None;
        }
        self.find.prepare_keyboard(ctx)
    }

    pub fn show(&mut self, ui: &mut egui::Ui, data: ViewData<'_>) -> Vec<Action> {
        let name = data.name;
        let data_items_count = data.items.len();
        if !data.visible || !ui.is_enabled() || self.confirm_delete {
            self.find.close(ui.ctx());
        }
        let mut actions = ui
            .add_enabled_ui(!self.confirm_delete, |ui| self.show_shelf(ui, data))
            .inner;
        if self.confirm_delete {
            self.delete_confirmation(ui.ctx(), name, data_items_count, &mut actions);
        }
        actions
    }

    fn show_shelf(&mut self, ui: &mut egui::Ui, data: ViewData<'_>) -> Vec<Action> {
        let menu_open =
            !ui.is_enabled() || self.confirm_delete || egui::Popup::is_any_open(ui.ctx());
        let keyboard_blocked = menu_open || self.find.is_open() || ui.ctx().text_edit_focused();
        let rect = ui.max_rect();
        let now = ui.input(|i| i.time);
        let pointer_inside = ui.rect_contains_pointer(rect)
            || ui.input(|i| i.pointer.latest_pos().is_some_and(|p| rect.contains(p)));
        if pointer_inside && !menu_open && ui.input(|i| i.modifiers.ctrl) {
            // Raw wheel events preserve direction and distance while egui's
            // smoothed zoom can replay an old delta after the gesture ends.
            let wheel = ui.input(|i| raw_ctrl_wheel(&i.raw.events));
            if wheel != 0.0 {
                self.zoom_by(wheel, now);
            }
        }
        let previous_compact = self.grid.compact;
        let grouped = self.grouping != ShelfGrouping::Flat;
        let color_grouped = grouped && self.grouping == ShelfGrouping::Color;
        self.grid = plain::Grid::with_layout(
            rect.width(),
            rect.height()
                - if grouped && self.compact {
                    grouping::COMPACT_HEADER_SPACE
                } else {
                    0.0
                },
            self.square_edge.value(now),
            self.row_width,
            self.compact,
            data.items.len(),
            self.hide_shelf_name,
        );
        self.grouped_layout =
            grouping::Layout::new(self.grouping, self.group_order, data.items, self.grid);
        if previous_compact != self.grid.compact {
            for (id, jar) in &self.jars {
                if jar.label.lid == "Audio" {
                    self.previews.remove(id);
                }
            }
        }
        let columns = self.grid.columns;
        let columns_changed = columns != self.columns;
        if columns_changed {
            self.reveal_selected = true;
        }
        self.columns = columns;
        let first_layout = !self.layout_initialized || (previous_compact != self.grid.compact);
        if first_layout {
            // Restore directly into the first native viewport's actual grid.
            // Hidden windows can have any remembered width, not just four columns.
            for (id, jar) in &mut self.jars {
                jar.active = Tween::fixed(f32::from(self.selection.contains(id)));
                let (column, row) = self.grid.position(jar.index);
                jar.row = row;
                let tile = self
                    .grouped_layout
                    .as_ref()
                    .and_then(|layout| layout.get(jar.index))
                    .unwrap_or_else(|| self.grid.rect(column as f32, row as f32));
                jar.plain_x = Tween::fixed(tile.min.x);
                jar.plain_y = Tween::fixed(tile.min.y);
            }
            self.layout_initialized = true;
        }
        if self.behavior.animate_shelf {
            self.fade.fade_shelf(data.visible, now);
        } else {
            self.fade = Tween::fixed(f32::from(data.visible));
        }
        ui.set_opacity(self.fade.value(now));
        let palette = self.theme.palette();
        ui.painter().rect_filled(rect, 14.0, palette.window);
        if !data.visible {
            ui.disable();
            self.drag(None);
            self.section_drag = None;
            self.drop_hover = None;
            egui::Popup::close_all(ui.ctx());
        }
        // Sorting is a local gesture, with Shift held for its entire lifetime.
        // Never turn a cancelled sort into a native transfer halfway through.
        // X11 may deliver ButtonRelease and KeyRelease in one redraw. The
        // modifiers on the actual drop decide whether sorting was cancelled.
        let shift_at_drop = ui.input(|i| {
            i.events
                .iter()
                .rev()
                .find_map(|e| match e {
                    egui::Event::PointerButton {
                        button: egui::PointerButton::Primary,
                        pressed: false,
                        modifiers,
                        ..
                    } => Some(modifiers.shift),
                    _ => None,
                })
                .unwrap_or(i.modifiers.shift)
        });
        if self.dragging.is_some() && !self.native_drag && !shift_at_drop {
            self.drag(None);
            ui.ctx().stop_dragging();
        }
        self.sync(data.items, now);
        let mut actions = Vec::new();
        if !data.visible && !self.fade.moving(now) && self.fade.value(now) == 0.0 {
            actions.push(Action::Hidden);
        }
        let pitch = self.grid.pitch();
        let rows = self
            .jars
            .values()
            .map(|item| self.grid.position(item.index).1.max(item.row) + 1)
            .max()
            .unwrap_or(1);
        let height = self.grid.height(rows);
        let header = Rect::from_min_max(
            rect.min + egui::vec2(8.0, 8.0),
            egui::pos2(rect.right() - 8.0, rect.top() + self.grid.header),
        );
        let background = ui.interact(
            rect,
            egui::Id::unique("shelf-boards"),
            Sense::click_and_drag(),
        );
        let mut menu_responses = Vec::new();
        if background.drag_started_by(egui::PointerButton::Primary) {
            let origin = ui.input(|i| i.pointer.press_origin()).unwrap_or(rect.min);
            if ui.input(|i| i.modifiers.alt) || (!self.hide_shelf_name && header.contains(origin)) {
                self.marquee = None;
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
            } else {
                let baseline = if ui.input(|i| i.modifiers.ctrl) {
                    self.selection.clone()
                } else {
                    HashSet::new()
                };
                self.marquee = Some((origin, baseline));
            }
        }
        if let Some((origin, baseline)) = &self.marquee {
            if let Some(pointer) = ui.input(|i| i.pointer.latest_pos()) {
                let marquee = Rect::from_two_pos(*origin, pointer);
                self.selection = baseline.clone();
                for item in data.items {
                    let index = self.jars[&item.id].index;
                    let (column, row) = self.grid.position(index);
                    let tile = self.grouped_layout.as_ref().map_or_else(
                        || self.grid.rect(column as f32, row as f32),
                        |layout| layout.rect(index),
                    );
                    let offset = if self.grid.compact {
                        egui::vec2(self.rendered_scroll, 0.0)
                    } else {
                        egui::vec2(0.0, self.rendered_scroll)
                    };
                    if marquee.intersects(tile.translate(rect.min.to_vec2() - offset)) {
                        self.selection.insert(item.id);
                    }
                }
                self.selected = data
                    .items
                    .iter()
                    .find(|item| self.selection.contains(&item.id))
                    .map(|item| item.id);

                ui.ctx().request_repaint();
            }
            if ui.input(|i| i.pointer.any_released()) {
                self.marquee = None;
            }
        }
        let (horizontal, vertical) = ui.input(|i| {
            let horizontal = i.key_pressed(egui::Key::ArrowRight) as i32
                - i.key_pressed(egui::Key::ArrowLeft) as i32;
            let vertical = i.key_pressed(egui::Key::ArrowDown) as i32
                - i.key_pressed(egui::Key::ArrowUp) as i32;
            (horizontal, vertical)
        });
        let order = self
            .grouped_layout
            .as_ref()
            .map(|layout| layout.order.as_slice());
        let first = order
            .and_then(|indices| indices.first())
            .copied()
            .unwrap_or(0);
        let last = order
            .and_then(|indices| indices.last())
            .copied()
            .unwrap_or_else(|| data.items.len().saturating_sub(1));
        if !keyboard_blocked && (horizontal != 0 || vertical != 0) && !data.items.is_empty() {
            let old = data
                .items
                .iter()
                .position(|i| Some(i.id) == self.selected)
                .unwrap_or(first);
            let next = if let Some(layout) = &self.grouped_layout {
                layout.navigate(old, horizontal, vertical)
            } else {
                let direction = if self.grid.compact {
                    horizontal * self.grid.rows as i32 + vertical
                } else {
                    horizontal + columns as i32 * vertical
                };
                (old as i32 + direction).clamp(0, data.items.len() as i32 - 1) as usize
            };
            self.select(&data.items[next]);
        }
        if !keyboard_blocked
            && ui.input(|i| i.key_pressed(egui::Key::Home))
            && let Some(item) = data.items.get(first)
        {
            self.select(item);
        }
        if !keyboard_blocked
            && ui.input(|i| i.key_pressed(egui::Key::End))
            && let Some(item) = data.items.get(last)
        {
            self.select(item);
        }
        if !keyboard_blocked && ui.input(|i| i.focused) {
            if ui.input_mut(|i| i.consume_key(egui::Modifiers::CTRL, egui::Key::A)) {
                self.select_all(data.items);
            } else if ui.input_mut(|i| i.consume_key(egui::Modifiers::CTRL, egui::Key::I)) {
                self.invert_selection(data.items);
            }
        }
        if !keyboard_blocked
            && data.visible
            && self.selection.len() == 1
            && let Some(id) = self.selected
            && ui.input(|input| input.focused)
            && consume_quick_look_key(ui.ctx())
        {
            actions.push(Action::QuickLook(id));
        }
        // Navigation and Delete can arrive in one frame. Resolve selection first.
        if !keyboard_blocked && ui.input(|i| i.key_pressed(egui::Key::Delete)) {
            let ids = self.selection_in_order(data.items);
            if ids.len() == 1 {
                actions.push(Action::Remove(ids[0]));
            }
            if ids.len() > 1 {
                actions.push(Action::RemoveMany(ids));
            }
        }
        let max_scroll = if let Some(layout) = &self.grouped_layout {
            (layout.extent
                - if self.grid.compact {
                    rect.width()
                } else {
                    rect.height()
                })
            .max(0.0)
        } else if self.grid.compact {
            (self.grid.width() - rect.width()).max(0.0)
        } else {
            (height - rect.height()).max(0.0)
        };
        let drag_pointer = if self.native_drag {
            None
        } else {
            ui.input(|i| i.pointer.latest_pos())
        };
        if !menu_open && (pointer_inside || drag_pointer.is_some_and(|p| rect.contains(p))) {
            let wheel = ui.input(|i| raw_scroll_wheel(&i.raw.events, rect.height()));
            if wheel != 0.0 && !ui.input(|i| i.modifiers.ctrl) {
                self.reveal_selected = false;
                self.scroll.retarget_linear(
                    (self.scroll.target - wheel * 1.8).clamp(0.0, max_scroll),
                    now,
                    0.08,
                );
            }
            if (self.drag_origin.is_some() || self.section_drag.is_some())
                && ui.input(|i| i.pointer.primary_down())
                && let Some(pointer) = drag_pointer
            {
                let (along, start, end) = if self.grid.compact {
                    (pointer.x, rect.left(), rect.right())
                } else {
                    (pointer.y, rect.top(), rect.bottom())
                };
                let forward = ((along - end + 45.0) / 45.0).clamp(0.0, 1.0);
                let backward = ((start + 45.0 - along) / 45.0).clamp(0.0, 1.0);
                let delta = (forward - backward) * ui.input(|i| i.stable_dt).min(0.05) * 550.0;
                if delta != 0.0 {
                    self.reveal_selected = false;
                    let current = self.scroll.value(now);
                    let target = (current + delta).clamp(0.0, max_scroll);
                    self.scroll = Tween::fixed(target);
                    if current != target {
                        ui.ctx().request_repaint();
                    }
                }
            }
        }
        if self.reveal_selected && self.drag_origin.is_none() && self.section_drag.is_none() {
            if let Some(item) = self.selected.and_then(|id| self.jars.get(&id)) {
                let (column, row) = self.grid.position(item.index);
                let tile = self
                    .grouped_layout
                    .as_ref()
                    .map_or_else(
                        || self.grid.rect(column as f32, row as f32),
                        |layout| layout.rect(item.index),
                    )
                    .expand(12.0);
                let target = if self.grid.compact {
                    self.scroll.target.clamp(
                        (tile.right() - rect.width())
                            .max(0.0)
                            .min(tile.left().max(0.0)),
                        tile.left().max(0.0),
                    )
                } else {
                    let (top, bottom) = if grouped {
                        (self.grid.header.max(7.0), rect.height() - 7.0)
                    } else {
                        (0.0, rect.height())
                    };
                    let upper = (tile.top() - top).max(0.0);
                    self.scroll
                        .target
                        .clamp((tile.bottom() - bottom).clamp(0.0, upper), upper)
                };
                if first_layout {
                    self.scroll = Tween::fixed(target.min(max_scroll));
                } else {
                    self.scroll
                        .retarget_linear(target.min(max_scroll), now, 0.10);
                }
            }
            self.reveal_selected = false;
        }
        if !self.behavior.animate_items {
            self.scroll.settle();
        }
        if let Some(target) = plain::scrollbar(
            ui,
            rect,
            max_scroll,
            self.scroll.value(now),
            (self.grid.compact, self.grid.header),
            self.theme.palette(),
        ) {
            self.reveal_selected = false;
            self.scroll = Tween::fixed(target);
        }
        // Retarget on contraction too, so a scrolled shelf never ends below its last row.
        if self.scroll.target > max_scroll {
            self.scroll.retarget_linear(
                max_scroll,
                now,
                if self.behavior.animate_items {
                    0.08
                } else {
                    0.0
                },
            );
        }
        let offset = self.scroll.value(now).clamp(0.0, max_scroll);
        self.rendered_scroll = offset;

        if self.returning.is_some_and(|id| {
            self.jars.get(&id).is_none_or(|jar| {
                jar.offset_x.target == 0.0
                    && jar.offset_y.target == 0.0
                    && !jar.offset_x.moving(now)
                    && !jar.offset_y.moving(now)
            })
        }) {
            self.returning = None;
        }
        let mut ids = Vec::with_capacity(self.jars.len());
        if let Some(layout) = &self.grouped_layout {
            ids.extend(
                self.jars
                    .iter()
                    .filter_map(|(&id, jar)| (!jar.alive).then_some(id)),
            );
            ids.extend(layout.order.iter().map(|&index| data.items[index].id));
        } else {
            ids.extend(self.jars.keys().copied());
            ids.sort_by_key(|id| {
                (
                    self.dragging == Some(*id) || self.returning == Some(*id),
                    self.jars[id].moving(now),
                    self.jars[id].index,
                )
            });
        }
        let cavity = Rect::from_min_max(
            rect.min + egui::vec2(7.0, self.grid.header.max(7.0)),
            rect.max - egui::vec2(7.0, 7.0),
        );
        let mut drawings = Vec::new();
        let mut visible_previews = Vec::new();
        let mut nearby_previews = Vec::new();
        let drop_enabled = data.visible && !menu_open && !grouped;
        self.drop_layout.reset(self.grid.compact);
        let scroll_delta = if self.grid.compact {
            egui::vec2(offset, 0.0)
        } else {
            egui::vec2(0.0, offset)
        };
        let mut headings = self
            .grouped_layout
            .iter()
            .flat_map(|layout| &layout.sections)
            .peekable();
        for id in ids {
            let jar = self.jars.get_mut(&id).unwrap();
            if jar.alive
                && let Some(heading) = headings.next_if(|heading| heading.first == jar.index)
                && let Some(response) = heading.paint(
                    ui,
                    rect.min.to_vec2() - scroll_delta,
                    cavity.intersect(ui.clip_rect()),
                    self.theme.palette(),
                )
                && response.drag_started_by(egui::PointerButton::Primary)
                && !menu_open
            {
                if ui.input(|i| i.modifiers.alt) {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
                } else {
                    self.section_drag = Some(heading.kind);
                    self.reveal_selected = false;
                }
            }
            let jar_rect = Rect::from_min_size(
                rect.min + egui::vec2(jar.plain_x.value(now), jar.plain_y.value(now))
                    - scroll_delta,
                self.grid.rect(0.0, 0.0).size(),
            );
            if drop_enabled && jar.alive && jar_rect.intersect(cavity).is_positive() {
                self.drop_layout
                    .add(jar.index, data.items, jar_rect, cavity);
            }
            let local_drag = self.drag_origin.is_some()
                && self.selection.contains(&id)
                && drag_pointer.is_some();
            if matches!(
                jar.kind,
                ItemKind::Image | ItemKind::File | ItemKind::Folder | ItemKind::Link
            ) || jar.label.style == labels::Style::Emoji
            {
                if local_drag || (cavity.is_positive() && jar_rect.intersects(cavity)) {
                    visible_previews.push(id);
                } else if jar_rect.intersects(rect.expand2(egui::vec2(0.0, pitch))) {
                    nearby_previews.push(id);
                }
            }
            if !local_drag && (!cavity.is_positive() || !jar_rect.intersects(cavity)) {
                jar.hover.to(0.0, now, 0.0, 0.18);
                jar.active.to(
                    f32::from(jar.alive && self.selection.contains(&id)),
                    now,
                    0.0,
                    0.20,
                );
                jar.drag.to(
                    f32::from(jar.alive && (self.dragging == Some(id) || local_drag)),
                    now,
                    0.0,
                    0.16,
                );
                if !self.behavior.animate_items {
                    jar.settle();
                }
                continue;
            }
            let hit = jar_rect.intersect(cavity);
            let interactive = jar.alive && jar.presence.value(now) > 0.0 && hit.is_positive();
            if !jar.fonts_checked {
                fonts::ensure_text(
                    ui.ctx(),
                    &format!("{} {}", jar.label.primary, jar.label.secondary),
                );
                jar.fonts_checked = true;
            }
            let response = ui.interact(
                if hit.is_positive() {
                    hit
                } else {
                    Rect::NOTHING
                },
                egui::Id::unique(id),
                if !interactive {
                    Sense::hover()
                } else {
                    Sense::click_and_drag()
                },
            );
            if self.grid.compact && jar.label.style == labels::Style::Link {
                response.clone().on_hover_text(&jar.label.row_link);
            }
            let downloading_image = self.downloading_image == Some(id);
            if downloading_image {
                response.clone().on_hover_text("Downloading image…");
            } else if jar.label.style == labels::Style::LinkedImage {
                response
                    .clone()
                    .on_hover_text("Image downloaded from a link");
            }
            let unavailable = self.unavailable_references.contains(&id);
            let missing_label = if jar.kind == ItemKind::Folder {
                "Missing folder"
            } else {
                "Missing file"
            };
            if let Some(path) = &jar.reference_path {
                response.clone().on_hover_text(if unavailable {
                    format!("{missing_label}\n{path}\nRight-click to locate a replacement.")
                } else {
                    path.clone()
                });
            }
            response.widget_info(|| {
                egui::WidgetInfo::selected(
                    egui::Role::Button,
                    jar.alive,
                    self.selection.contains(&id),
                    format!(
                        "{}: {}. {}Right-click for actions; double-click to copy; {}Delete to remove.",
                        if downloading_image {
                            "Downloading image"
                        } else if unavailable {
                            missing_label
                        } else {
                            jar.kind_label()
                        },
                        jar.title,
                        jar.group_color.map_or(String::new(), |color| format!("{}. ", grouping::color_label(color))),
                        if color_grouped {
                            "Shift-drag to change color group; "
                        } else if grouped {
                            ""
                        } else {
                            "Shift-drag to sort; "
                        },
                    ),
                )
            });
            if interactive {
                menu_responses.push((id, response.clone()));
                if response.clicked() {
                    if ui.input(|i| i.modifiers.ctrl) {
                        if !self.selection.insert(id) {
                            self.selection.remove(&id);
                        }
                        self.selected = if self.selection.contains(&id) {
                            Some(id)
                        } else {
                            data.items
                                .iter()
                                .find(|item| self.selection.contains(&item.id))
                                .map(|item| item.id)
                        };
                    } else {
                        self.selection.clear();
                        self.selection.insert(id);
                        self.selected = Some(id);
                    }
                } else if response.gained_focus() && self.selection.is_empty() {
                    self.selection.insert(id);
                    self.selected = Some(id);
                }
                if response.double_clicked() {
                    actions.push(Action::Copy(id));
                }
                if response.drag_started_by(egui::PointerButton::Primary) {
                    if ui.input(|i| i.modifiers.alt) {
                        ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
                    } else {
                        if !self.selection.contains(&id) {
                            self.selection.clear();
                            self.selection.insert(id);
                        }
                        self.selected = Some(id);
                        let local = ui.input(|i| i.modifiers.shift);
                        if (local && (!grouped || color_grouped)) || (!local && data.drag_ready) {
                            self.returning = None;
                            self.dragging = Some(id);
                            self.native_drag = !local;
                            self.drag_origin = local
                                .then(|| ui.input(|i| i.pointer.press_origin()))
                                .flatten();
                            self.drag_scroll = offset;
                            if local && color_grouped {
                                self.color_drag_items.clone_from(&self.selection);
                            }
                        }
                        if !local && data.drag_ready {
                            let ids: Vec<_> = data
                                .items
                                .iter()
                                .filter(|item| self.selection.contains(&item.id))
                                .map(|item| item.id)
                                .collect();
                            if ids.len() > 1 {
                                actions.push(Action::DragMany(ids));
                            } else {
                                actions.push(Action::Drag(id));
                            }
                        }
                    }
                }
            }
            jar.hover
                .to(f32::from(jar.alive && response.hovered()), now, 0.0, 0.18);
            jar.active.to(
                f32::from(jar.alive && self.selection.contains(&id)),
                now,
                0.0,
                0.20,
            );
            jar.drag.to(
                f32::from(jar.alive && (self.dragging == Some(id) || local_drag)),
                now,
                0.0,
                0.16,
            );
            if local_drag || (self.dragging == Some(id) && drag_pointer.is_some()) {
                if let Some((pos, origin)) = drag_pointer.zip(self.drag_origin) {
                    let scroll = offset - self.drag_scroll;
                    let scroll_movement = if self.grid.compact {
                        egui::vec2(scroll, 0.0)
                    } else {
                        egui::vec2(0.0, scroll)
                    };
                    let movement = pos - origin + scroll_movement;
                    jar.offset_x = Tween::fixed(movement.x);
                    jar.offset_y = Tween::fixed(movement.y);
                }
            } else if self.returning == Some(id) {
                // Keep the release offset in step with the reordered tile's
                // position. Different durations can briefly send it above
                // the shelf header before it returns to the drop position.
                jar.offset_x.retarget_linear(0.0, now, 0.12);
                jar.offset_y.retarget_linear(0.0, now, 0.12);
            } else {
                jar.offset_x.to(0.0, now, 0.0, 0.30);
                jar.offset_y.to(0.0, now, 0.0, 0.30);
            }
            if !self.behavior.animate_items {
                jar.settle();
            }
            let copied = jar.copied.map_or(0.0, |t| copy_pulse(now - t));
            let present = jar.presence.value(now);
            let dragging = jar.drag.value(now);
            let active = jar.active.value(now);
            let raised = jar.hover.value(now).max(active).max(dragging);
            let pose = Pose {
                center: egui::pos2(jar_rect.center().x, jar_rect.bottom()),
                scale: (0.86 + 0.14 * present) * (1.0 + active * 0.035 + copied * 0.015),
                angle: if self.behavior.animate_items {
                    dragging * (now as f32 * 12.0).sin() * 0.018
                } else {
                    0.0
                },
                lift: (1.0 - present) * 12.0
                    + raised * 5.0
                    + copied * 2.5
                    + dragging
                        * if self.behavior.animate_items {
                            2.0 + (now as f32 * 3.8).sin()
                        } else {
                            2.0
                        },
                opacity: present,
                offset: egui::vec2(jar.offset_x.value(now), jar.offset_y.value(now)),
            };
            // Use the grid mode because fractional origins can round the tile bounds.
            let drawing = Drawing::layout(
                ui,
                id,
                jar,
                jar_rect,
                pose,
                (
                    self.grid.compact,
                    self.unavailable_references.contains(&id),
                    downloading_image,
                    self.previews.get(&id),
                    self.theme.palette(),
                ),
            );
            drawings.push(drawing);
        }
        // Lay out every visible string first: a later glyph may grow the font atlas.
        let atlas_size = ui.ctx().fonts(|f| {
            let [w, h] = f.font_image_size();
            egui::vec2(w as f32, h as f32)
        });
        let item_painter = ui
            .painter()
            .with_clip_rect(cavity.intersect(ui.clip_rect()));
        // A tile crossing a grid cell paints over tiles already settled.
        for moving in [false, true] {
            for drawing in &drawings {
                if self
                    .jars
                    .get(&drawing.id)
                    .is_some_and(|jar| jar.plain_x.moving(now) || jar.plain_y.moving(now))
                    == moving
                    && !(self.drag_origin.is_some()
                        && self.selection.contains(&drawing.id)
                        && drag_pointer.is_some())
                {
                    drawing.paint(&item_painter, atlas_size);
                }
            }
        }
        if let Some(target) = self
            .drop_hover
            .and_then(|position| self.drop_layout.target(position))
        {
            let marker = Rect::from_two_pos(target.marker[0], target.marker[1]).expand(1.5);
            ovenling_ui::drop_target(ui, marker, ui.input(|i| i.raw.hovered_files.len()), true);
        }
        if let Some(id) = self.dragging.filter(|_| self.drag_origin.is_some()) {
            let color_drop = drag_pointer
                .filter(|&pointer| color_grouped && !menu_open && cavity.contains(pointer))
                .and_then(|pointer| {
                    self.grouped_layout
                        .as_ref()?
                        .color_drop(pointer - rect.min.to_vec2() + scroll_delta)
                })
                .filter(|target| {
                    data.items.iter().any(|item| {
                        self.color_drag_items.contains(&item.id) && item.group_color != target.color
                    })
                });
            if let Some(target) = &color_drop {
                let bounds = target
                    .bounds
                    .translate(rect.min.to_vec2() - scroll_delta)
                    .expand(4.)
                    .intersect(cavity);
                if bounds.is_positive() {
                    ovenling_ui::drop_target(ui, bounds, self.color_drag_items.len(), true);
                }
            }
            if drag_pointer.is_some() {
                for drawing in drawings
                    .iter()
                    .filter(|drawing| self.selection.contains(&drawing.id))
                {
                    drawing.paint(&item_painter, atlas_size);
                }
            }
            if ui.input(|i| i.pointer.primary_released()) {
                if shift_at_drop && let Some(pos) = drag_pointer.filter(|p| rect.contains(*p)) {
                    if let Some(target) = color_drop {
                        let ids = data
                            .items
                            .iter()
                            .filter(|item| self.color_drag_items.contains(&item.id))
                            .map(|item| item.id)
                            .collect();
                        actions.push(Action::SetGroupColor(ids, target.color));
                    } else if !grouped {
                        let ids = self.selection_in_order(data.items);
                        match self.sort_at(id, pos - rect.min.to_vec2(), data.items.len()) {
                            Action::Reorder(_, target) if ids.len() > 1 => {
                                actions.push(Action::ReorderMany(ids, target))
                            }
                            action => actions.push(action),
                        }
                    }
                }
                self.drag(None);
            }
        }
        if let Some(source) = self.section_drag {
            let drop = drag_pointer
                .filter(|&pointer| !menu_open && cavity.contains(pointer))
                .and_then(|pointer| {
                    self.grouped_layout
                        .as_ref()?
                        .section_drop(source, pointer - rect.min.to_vec2() + scroll_delta)
                });
            if let Some(target) = &drop {
                let clip = item_painter.clip_rect().shrink(2.0);
                if clip.is_positive() {
                    let marker = target.marker.map(|point| {
                        let point = point + rect.min.to_vec2() - scroll_delta;
                        egui::pos2(
                            point.x.clamp(clip.left(), clip.right()),
                            point.y.clamp(clip.top(), clip.bottom()),
                        )
                    });
                    item_painter
                        .line_segment(marker, egui::Stroke::new(3.0, self.theme.palette().accent));
                }
            }
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            if ui.input(|i| i.pointer.primary_released() || !i.pointer.primary_down()) {
                if let Some(target) = drop
                    && ui.input(|i| i.pointer.primary_released())
                {
                    self.group_order.reorder(source, target.kind);
                }
                self.section_drag = None;
                ui.ctx().request_repaint();
            }
        }
        if let Some((origin, _)) = self.marquee
            && let Some(pointer) = ui.input(|i| i.pointer.latest_pos())
        {
            let marquee = Rect::from_two_pos(origin, pointer);
            ui.painter().rect_filled(
                marquee,
                2.0,
                self.theme.palette().accent.gamma_multiply(0.18),
            );
            ui.painter().rect_stroke(
                marquee,
                2.0,
                egui::Stroke::new(1.0, self.theme.palette().accent),
                egui::StrokeKind::Inside,
            );
        }
        if data.items.is_empty() && self.jars.is_empty() {
            let area =
                Rect::from_center_size(cavity.center(), egui::vec2(cavity.width().min(300.), 100.));
            if cavity.height() >= 100. && cavity.width() >= 180. {
                let mut child = ui.new_child(egui::UiBuilder::new().max_rect(area));
                child.visuals_mut().override_text_color = Some(self.theme.palette().ink);
                ovenling_ui::empty(
                    &mut child,
                    "Empty shelf",
                    "Drop items here or paste with Ctrl+V",
                    None,
                );
            } else {
                ui.painter().text(
                    cavity.center(),
                    egui::Align2::CENTER_CENTER,
                    "Drop items here",
                    egui::FontId::proportional(14.),
                    self.theme.palette().ink,
                );
            }
        }
        self.visible_previews = visible_previews.len();
        visible_previews.extend(nearby_previews);
        let edge = if self.grid.compact {
            64.0
        } else {
            self.grid.edge * 2.0
        };
        self.preview_edge = bucket_preview_edge(edge * ui.ctx().pixels_per_point());
        self.preview_ids = visible_previews;
        let palette = self.theme.palette();
        if !self.hide_shelf_name {
            ui.painter().line_segment(
                [
                    egui::pos2(rect.left() + 1.0, rect.top() + plain::HEADER + 0.5),
                    egui::pos2(rect.right() - 1.0, rect.top() + plain::HEADER + 0.5),
                ],
                egui::Stroke::new(1.0, palette.border),
            );
            if let Some(button) = plain::header_content(
                ui,
                header,
                data.name,
                self.show_close_button.then_some(self.close_button_position),
                palette,
            ) {
                if !menu_open && button.clicked() {
                    actions.push(Action::Hide);
                }
                self.context_menu(&button, data.name, data.items, None, &mut actions);
            }
        }
        ui.painter().rect_stroke(
            rect.shrink(0.5),
            14.0,
            egui::Stroke::new(1.0, palette.border),
            egui::StrokeKind::Inside,
        );
        plain::resize_edges(ui, rect);
        for (id, response) in menu_responses {
            if response.secondary_clicked() {
                if !ui.input(|input| input.modifiers.alt) || self.selection.is_empty() {
                    if !self.selection.contains(&id) {
                        self.selection.clear();
                        self.selection.insert(id);
                    }
                    self.selected = Some(id);
                }
                self.marquee = None;
            }
            self.context_menu(&response, data.name, data.items, Some(id), &mut actions);
        }
        self.context_menu(&background, data.name, data.items, None, &mut actions);
        if !menu_open
            && let Some(index) = self.find.show(
                ui,
                rect,
                self.theme.palette(),
                data.items,
                self.grouped_layout
                    .as_ref()
                    .map(|layout| layout.order.as_slice()),
            )
        {
            self.select(&data.items[index]);
            ui.ctx().request_repaint();
        }
        if self.fade.moving(now)
            || self.scroll.moving(now)
            || self.square_edge.moving(now)
            || self.jars.values().any(|jar| jar.moving(now))
        {
            ui.ctx().request_repaint();
        }
        actions
    }
}

fn raw_ctrl_wheel(events: &[egui::Event]) -> f32 {
    events
        .iter()
        .filter_map(|event| match event {
            egui::Event::MouseWheel {
                unit,
                delta,
                modifiers,
                ..
            } if modifiers.ctrl => Some(
                (delta.x + delta.y)
                    * match unit {
                        egui::MouseWheelUnit::Point => 1.0,
                        egui::MouseWheelUnit::Line => 40.0,
                        egui::MouseWheelUnit::Page => 160.0,
                    },
            ),
            _ => None,
        })
        .sum()
}
fn raw_scroll_wheel(events: &[egui::Event], page: f32) -> f32 {
    events
        .iter()
        .filter_map(|event| match event {
            egui::Event::MouseWheel {
                unit,
                delta,
                modifiers,
                ..
            } if !modifiers.ctrl => Some(
                delta.y
                    * match unit {
                        egui::MouseWheelUnit::Point => 1.0,
                        egui::MouseWheelUnit::Line => 40.0,
                        egui::MouseWheelUnit::Page => page,
                    },
            ),
            _ => None,
        })
        .sum()
}
struct Drawing {
    compact: bool,
    audio: bool,
    audio_cover_u: f32,
    has_side_preview: bool,
    selected: f32,
    blurred: Option<egui::TextureId>,
    palette: theme::Palette,
    id: Uuid,
    rect: Rect,
    pose: Pose,
    lid: Arc<egui::Galley>,
    show_lid: bool,
    lid_pos: Pos2,
    bottom_label: bool,
    link_square: bool,
    link_rest: Option<(Arc<egui::Galley>, Pos2)>,
    label: Arc<egui::Galley>,
    label_pos: Pos2,
    label_ink: Color32,
    label_halo: Option<Color32>,
    swatch: Option<Color32>,
    group_color: Option<GroupColor>,
    preview: Option<(egui::TextureId, Rect)>,
    favicon: Option<(egui::TextureId, Rect)>,
    emoji: Option<(egui::TextureId, Rect)>,
    badge: Option<plain::Badge>,
}
impl Drawing {
    fn paint(&self, painter: &egui::Painter, atlas: Vec2) {
        self.paint_plain(painter, atlas);
        if let Some(color) = self.group_color {
            let y = if self.compact {
                self.rect.center().y
            } else {
                self.rect.top() + 12.0
            };
            let position = self.pose.point(egui::pos2(self.rect.right() - 12.0, y));
            let mut painter = painter.clone();
            painter.multiply_opacity(self.pose.opacity);
            painter.circle_filled(position, 9.0, self.palette.paper);
            grouping::paint_marker(&painter, position, color, self.palette.ink);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hiding_shelf_name_removes_title_and_reclaims_layout_and_hit_test_space() {
        let ctx = egui::Context::default();
        configure(&ctx).unwrap();
        let item = Item::new(pantry_core::Content::text("note").unwrap());
        let mut view = ShelfView::new(Theme::Plain);
        view.set_behavior(BehaviorSettings {
            animate_shelf: false,
            animate_items: false,
            ..Default::default()
        });
        view.restore(std::slice::from_ref(&item));
        for mode in [ViewMode::Squares, ViewMode::Rows] {
            let mut origins = Vec::new();
            for hidden in [false, true] {
                view.set_view_settings(ViewSettings {
                    mode,
                    hide_shelf_name: hidden,
                    ..Default::default()
                });
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(
                            Pos2::ZERO,
                            egui::vec2(640.0, 400.0),
                        )),
                        time: Some(1.0),
                        ..Default::default()
                    },
                    |ui| {
                        view.show(
                            ui,
                            ViewData {
                                items: std::slice::from_ref(&item),
                                name: "Visible shelf title",
                                visible: true,
                                drag_ready: false,
                            },
                        );
                    },
                );
                output.textures_delta.clear();
                assert_eq!(output.shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Text(text) if text.galley.job.text == "Visible shelf title")), !hidden);
                let tile = view.grid.rect(0.0, 0.0);
                origins.push(tile.top());
                assert_eq!(view.grid.index_at(tile.center()), 0);
                assert_eq!(view.view_settings().hide_shelf_name, hidden);
                assert_eq!(view.grid.header, if hidden { 0.0 } else { plain::HEADER });
            }
            assert_eq!(origins[0] - origins[1], plain::HEADER);
        }
        let visible = plain::Grid::with_layout(640.0, 400.0, 128.0, 320.0, true, 20, false);
        let hidden = plain::Grid::with_layout(640.0, 400.0, 128.0, 320.0, true, 20, true);
        assert!(hidden.rows > visible.rows);
        let second_column = hidden.rect(1.0, 0.0);
        assert_eq!(hidden.index_at(second_column.center()), hidden.rows);
    }

    #[test]
    fn held_native_drag_keeps_animating_outside_until_finished() {
        let items = [Item::new(pantry_core::Content::text("note").unwrap())];
        for mode in [ViewMode::Squares, ViewMode::Rows] {
            let ctx = egui::Context::default();
            configure(&ctx).unwrap();
            let mut view = ShelfView::new(Theme::Plain);
            view.set_behavior(BehaviorSettings {
                animate_shelf: false,
                ..BehaviorSettings::default()
            });
            view.set_view_settings(ViewSettings {
                mode,
                ..ViewSettings::default()
            });
            view.restore(&items);
            let frame = |view: &mut ShelfView, time| {
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(
                            Pos2::ZERO,
                            egui::vec2(640.0, 400.0),
                        )),
                        time: Some(time),
                        events: vec![egui::Event::PointerGone],
                        ..Default::default()
                    },
                    |ui| {
                        view.show(
                            ui,
                            ViewData {
                                items: &items,
                                name: "test",
                                visible: true,
                                drag_ready: true,
                            },
                        );
                    },
                );
                output.textures_delta.clear();
                output
            };
            frame(&mut view, 1.0);
            view.drag(Some(items[0].id));
            frame(&mut view, 1.1);
            frame(&mut view, 1.3);
            frame(&mut view, 2.3);
            let held = frame(&mut view, 2.6);
            let held_again = frame(&mut view, 2.7);
            assert!(held.shapes != held_again.shapes, "{mode:?}");
            assert_eq!(
                held_again.viewport_output[&egui::ViewportId::ROOT].repaint_delay,
                std::time::Duration::ZERO,
            );

            view.native_finished();
            frame(&mut view, 2.8);
            let finished = frame(&mut view, 3.1);
            let finished_again = frame(&mut view, 3.2);
            assert!(finished.shapes == finished_again.shapes, "{mode:?}");
        }
    }

    #[test]
    fn disabled_modes_block_wheel_transitions_and_constrain_saved_view() {
        let mut view = ShelfView::new(Theme::Plain);
        view.set_behavior(BehaviorSettings {
            allow_rows: false,
            ..BehaviorSettings::default()
        });
        view.set_view_settings(ViewSettings {
            mode: ViewMode::Rows,
            square_size: plain::MIN_SQUARE_EDGE,
            ..ViewSettings::default()
        });
        assert_eq!(view.view_settings().mode, ViewMode::Squares);
        view.zoom_by(-120.0, 0.0);
        assert_eq!(view.view_settings().mode, ViewMode::Squares);

        view.set_behavior(BehaviorSettings {
            allow_squares: false,
            ..BehaviorSettings::default()
        });
        assert_eq!(view.view_settings().mode, ViewMode::Rows);
        view.zoom_by(120.0, 1.0);
        view.zoom_by(120.0, 2.0);
        assert_eq!(view.view_settings().mode, ViewMode::Rows);
    }

    #[test]
    fn wheel_scales_squares_before_entering_rows_and_scales_up_again() {
        let mut view = ShelfView::new(Theme::Plain);
        assert_eq!(view.square_edge.target, plain::DEFAULT_SQUARE_EDGE);
        view.zoom_by(-120.0, 0.0);
        assert!(!view.compact);
        assert_eq!(view.square_edge.target, plain::MIN_SQUARE_EDGE);
        view.zoom_by(-120.0, 1.25);
        assert!(view.compact);
        assert_eq!(view.row_width, plain::DEFAULT_ROW_WIDTH);
        view.zoom_by(-120.0, 1.29);
        assert_eq!(view.row_width, plain::MIN_ROW_WIDTH);
        view.zoom_by(-120.0, 1.30);
        assert_eq!(view.row_width, plain::MIN_ROW_WIDTH);
        view.zoom_by(-120.0, 1.31);
        assert_eq!(view.row_width, plain::MIN_ROW_WIDTH);
        for tick in 0..10 {
            view.zoom_by(-120.0, 1.3 + tick as f64 * 0.1);
            assert!(view.compact);
        }
        assert_eq!(view.row_width, plain::MIN_ROW_WIDTH);
        view.zoom_by(-120.0, 2.4);
        assert_eq!(view.row_width, plain::MIN_ROW_WIDTH);
        view.zoom_by(120.0, 2.5);
        assert_eq!(view.row_width, plain::MAX_ROW_WIDTH);
        assert!(view.compact);
        view.zoom_by(120.0, 3.6);
        assert!(!view.compact);
        assert_eq!(view.square_edge.target, plain::MIN_SQUARE_EDGE);
        view.zoom_by(120.0, 3.85);
        assert!(view.square_edge.target > plain::MIN_SQUARE_EDGE);
        for tick in 0..20 {
            view.zoom_by(120.0, 4.0 + tick as f64 * 0.25);
        }
        assert_eq!(view.square_edge.target, plain::MAX_SQUARE_EDGE);
    }

    #[test]
    fn row_exit_uses_actual_ctrl_wheel_direction_not_smoothed_zoom() {
        let wheel = |y| egui::Event::MouseWheel {
            source: egui::MouseWheelSource::Unknown,
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, y),
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::CTRL,
        };
        assert_eq!(raw_ctrl_wheel(&[wheel(-120.0)]), -120.0);
        assert_eq!(raw_ctrl_wheel(&[wheel(10.0), wheel(-120.0)]), -110.0);
        assert_eq!(raw_ctrl_wheel(&[wheel(120.0)]), 120.0);
        assert_eq!(raw_ctrl_wheel(&[]), 0.0);
        let line = egui::Event::MouseWheel {
            source: egui::MouseWheelSource::Unknown,
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(0.0, -1.0),
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::CTRL,
        };
        assert_eq!(raw_ctrl_wheel(&[line]), -40.0);
    }

    #[test]
    fn entering_rows_snaps_previous_square_positions_before_painting() {
        let ctx = egui::Context::default();
        configure(&ctx).unwrap();
        let items: Vec<_> = (0..7)
            .map(|_| Item::new(pantry_core::Content::text("note").unwrap()))
            .collect();
        let mut view = ShelfView::new(Theme::Plain);
        view.restore(&items);
        view.layout_initialized = true;
        view.square_edge = Tween::fixed(plain::MIN_SQUARE_EDGE);
        view.zoom_by(-120.0, 1.0);
        assert!(view.compact);
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(640.0, 400.0))),
                time: Some(1.1),
                ..Default::default()
            },
            |ui| {
                view.show(
                    ui,
                    ViewData {
                        items: &items,
                        name: "test",
                        visible: true,
                        drag_ready: false,
                    },
                );
            },
        );
        output.textures_delta.clear();
        for (index, item) in items.iter().enumerate() {
            let (column, row) = view.grid.position(index);
            let jar = &view.jars[&item.id];
            let tile = view.grid.rect(column as f32, row as f32);
            assert_eq!(jar.plain_x.value(1.1), tile.min.x);
            assert_eq!(jar.plain_y.value(1.1), tile.min.y);
            assert!(!jar.plain_x.moving(1.1) && !jar.plain_y.moving(1.1));
        }
    }

    #[test]
    fn compact_insertion_and_removal_reflow_surviving_rows() {
        let mut items: Vec<_> = (0..5)
            .map(|_| Item::new(pantry_core::Content::text("note").unwrap()))
            .collect();
        let mut view = ShelfView::new(Theme::Plain);
        view.restore(&items);
        view.compact = true;
        view.grid = plain::Grid::with_layout(400.0, 200.0, 64.0, 160.0, true, items.len(), false);
        view.sync(&items, 1.0);
        view.layout_initialized = true;
        let added = Item::new(pantry_core::Content::text("new").unwrap());
        items.push(added);
        view.grid = plain::Grid::with_layout(400.0, 200.0, 64.0, 160.0, true, items.len(), false);
        view.sync(&items, 1.1);
        let removed = items.remove(0);
        view.grid = plain::Grid::with_layout(400.0, 200.0, 64.0, 160.0, true, items.len(), false);
        view.sync(&items, 1.2);
        assert!(!view.jars.contains_key(&removed.id));
        let shifted = &view.jars[&items[0].id];
        assert!(shifted.plain_y.moving(1.2));
        assert_eq!(shifted.plain_y.value(1.2), 108.0);
        assert_eq!(shifted.plain_y.target, 58.0);
        let dragged = items[0].id;
        view.dragging = Some(dragged);
        view.jars.get_mut(&dragged).unwrap().offset_x = Tween::fixed(30.0);
        view.drag(None);
        assert_eq!(view.jars[&dragged].offset_x.value(1.2), 30.0);
    }

    #[test]
    fn compact_reorder_moves_rows_within_and_across_columns() {
        let mut items: Vec<_> = (0..6)
            .map(|_| Item::new(pantry_core::Content::text("note").unwrap()))
            .collect();
        let mut view = ShelfView::new(Theme::Plain);
        view.restore(&items);
        view.compact = true;
        view.grid = plain::Grid::with_layout(400.0, 200.0, 64.0, 160.0, true, items.len(), false);
        view.sync(&items, 1.0);
        view.layout_initialized = true;

        items.swap(0, 1);
        view.sync(&items, 1.1);
        let moved = &view.jars[&items[0].id];
        assert_eq!(moved.plain_y.value(1.1), 108.0);
        assert_eq!(moved.plain_y.target, 58.0);
        assert!(moved.plain_y.moving(1.2));
        assert!(moved.plain_y.value(1.2) < 108.0);
        assert_eq!(moved.plain_y.value(1.4), 58.0);

        items.swap(0, 5);
        view.sync(&items, 1.5);
        for item in [&items[0], &items[5]] {
            let jar = &view.jars[&item.id];
            let (column, row) = view.grid.position(jar.index);
            let target = view.grid.rect(column as f32, row as f32);
            assert_eq!(jar.plain_x.target, target.min.x);
            assert_eq!(jar.plain_y.target, target.min.y);
            assert!(jar.plain_x.moving(1.6));
            assert_eq!(jar.presence.value(1.5), 1.0);
            assert_eq!(jar.plain_x.value(1.8), target.min.x);
        }
    }

    #[test]
    fn compact_resize_retargets_rows_from_their_current_positions() {
        let items: Vec<_> = (0..6)
            .map(|_| Item::new(pantry_core::Content::text("note").unwrap()))
            .collect();
        let mut view = ShelfView::new(Theme::Plain);
        view.restore(&items);
        view.compact = true;
        view.grid = plain::Grid::with_layout(400.0, 200.0, 64.0, 160.0, true, items.len(), false);
        view.sync(&items, 1.0);
        view.layout_initialized = true;
        let id = items[4].id;
        assert_eq!(view.jars[&id].plain_x.value(1.0), 354.0);

        view.grid = plain::Grid::with_layout(400.0, 300.0, 64.0, 160.0, true, items.len(), false);
        view.sync(&items, 1.1);
        assert_eq!(view.jars[&id].plain_x.value(1.1), 354.0);
        assert_eq!(view.jars[&id].plain_x.target, 186.0);
        let halfway = view.jars[&id].plain_x.value(1.2);
        assert!(halfway > 186.0 && halfway < 354.0);

        view.grid = plain::Grid::with_layout(400.0, 400.0, 64.0, 160.0, true, items.len(), false);
        view.sync(&items, 1.2);
        assert_eq!(view.jars[&id].plain_x.value(1.2), halfway);
        assert_eq!(view.jars[&id].plain_x.target, 18.0);
        assert_eq!(view.jars[&id].plain_x.value(1.5), 18.0);
    }

    #[test]
    fn square_zoom_animates_tiles_that_cross_a_row_boundary() {
        let ctx = egui::Context::default();
        configure(&ctx).unwrap();
        let items: Vec<_> = (0..8)
            .map(|_| Item::new(pantry_core::Content::text("note").unwrap()))
            .collect();
        let mut view = ShelfView::new(Theme::Plain);
        view.restore(&items);
        let show = |view: &mut ShelfView, time| {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(400.0, 400.0))),
                    time: Some(time),
                    ..Default::default()
                },
                |ui| {
                    view.show(
                        ui,
                        ViewData {
                            items: &items,
                            name: "test",
                            visible: true,
                            drag_ready: false,
                        },
                    );
                },
            );
            output.textures_delta.clear();
        };
        show(&mut view, 1.0);
        let old = view.jars[&items[2].id].plain_y.value(1.0);
        view.zoom_by(-120.0, 1.0);
        show(&mut view, 1.1);
        let jar = &view.jars[&items[2].id];
        assert!(view.grid.columns > 2);
        assert_eq!(jar.plain_y.value(1.1), old);
        assert!(jar.plain_y.target < old);
        assert!(jar.plain_y.moving(1.1));
        show(&mut view, 1.3);
        assert_eq!(
            view.jars[&items[2].id].plain_y.value(1.3),
            view.jars[&items[2].id].plain_y.target
        );
    }

    #[test]
    fn find_keyboard_selects_a_match_without_editing_the_shelf() {
        let ctx = egui::Context::default();
        configure(&ctx).unwrap();
        let items: Vec<_> = (0..24)
            .map(|index| {
                let text = if index >= 22 {
                    "Note\nA hidden GrÜNe detail"
                } else {
                    "Other note"
                };
                Item::new(pantry_core::Content::text(text).unwrap())
            })
            .collect();
        let mut view = ShelfView::new(Theme::Plain);
        view.restore(&items);
        view.select(&items[0]);
        let key = |key, modifiers| egui::Event::Key {
            key,
            physical_key: Some(key),
            pressed: true,
            repeat: false,
            modifiers,
        };
        let show = |view: &mut ShelfView, events: Vec<_>| {
            let mut actions = Vec::new();
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(400.0, 300.0))),
                    events,
                    ..Default::default()
                },
                |ui| {
                    view.prepare_find(ui.ctx());
                    actions = view.show(
                        ui,
                        ViewData {
                            items: &items,
                            name: "test",
                            visible: true,
                            drag_ready: false,
                        },
                    );
                },
            );
            output.textures_delta.clear();
            actions
        };

        show(&mut view, vec![key(egui::Key::F, egui::Modifiers::CTRL)]);
        assert!(ctx.text_edit_focused());
        let actions = show(
            &mut view,
            vec![
                egui::Event::Paste("GRÜNE".into()),
                key(egui::Key::Delete, egui::Modifiers::NONE),
            ],
        );
        assert!(
            !actions
                .iter()
                .any(|action| matches!(action, Action::Remove(_) | Action::RemoveMany(_)))
        );
        show(
            &mut view,
            vec![key(egui::Key::ArrowDown, egui::Modifiers::NONE)],
        );
        show(
            &mut view,
            vec![key(egui::Key::Enter, egui::Modifiers::NONE)],
        );
        assert!(!ctx.text_edit_focused());
        assert_eq!(view.selected, Some(items[23].id));
        assert!(matches!(view.copy_action(&items), Some(Action::Copy(id)) if id == items[23].id));
        show(&mut view, Vec::new());
        assert!(view.scroll.target > 0.0);
    }

    #[test]
    fn select_all_and_invert_keep_a_valid_anchor() {
        let items: Vec<_> = (0..3)
            .map(|_| Item::new(pantry_core::Content::text("note").unwrap()))
            .collect();
        let mut view = view();
        view.select(&items[1]);
        view.select_all(&items);
        assert_eq!(view.selection_in_order(&items).len(), 3);
        assert_eq!(view.selected, Some(items[1].id));
        view.invert_selection(&items);
        assert!(view.selection.is_empty());
        assert_eq!(view.selected, None);
        view.invert_selection(&items);
        assert_eq!(view.selection_in_order(&items).len(), 3);
        assert_eq!(view.selected, Some(items[0].id));
        view.selection.clear();
        view.selection.insert(items[0].id);
        view.selected = Some(items[0].id);
        view.invert_selection(&items);
        assert_eq!(
            view.selection_in_order(&items),
            vec![items[1].id, items[2].id]
        );
        assert_eq!(view.selected, Some(items[1].id));
    }
    #[test]
    fn copy_action_uses_the_ordered_live_selection_and_supports_single_items() {
        let items: Vec<_> = ["first", "second", "third"]
            .map(|text| Item::new(pantry_core::Content::text(text).unwrap()))
            .into();
        let mut view = view();
        assert!(view.copy_action(&items).is_none());
        view.select(&items[1]);
        assert!(matches!(view.copy_action(&items), Some(Action::Copy(id)) if id == items[1].id));
        view.restore_selection(
            &[items[2].id, Uuid::new_v4(), items[0].id],
            Some(items[2].id),
        );
        assert!(
            matches!(view.copy_action(&items), Some(Action::CopyMany(ids))
            if ids == vec![items[0].id, items[2].id])
        );
        assert!(
            matches!(view.copy_action(&items[..1]), Some(Action::Copy(id)) if id == items[0].id)
        );
    }
    fn view() -> ShelfView {
        ShelfView::new(Theme::Plain)
    }

    #[test]
    fn restored_grid_starts_settled_at_the_native_width_but_later_resizes_animate() {
        let ctx = egui::Context::default();
        configure(&ctx).unwrap();
        let items: Vec<_> = (0..9)
            .map(|_| Item::new(pantry_core::Content::text("note").unwrap()))
            .collect();
        for width in [200.0, 340.0, 826.0] {
            let mut view = ShelfView::new(Theme::Plain);
            view.restore(&items);
            view.select(items.last().unwrap());
            for time in [1.0, 1.05, 1.15, 1.35] {
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(
                            Pos2::ZERO,
                            egui::vec2(width, 400.0),
                        )),
                        time: Some(time),
                        ..Default::default()
                    },
                    |ui| {
                        view.show(
                            ui,
                            ViewData {
                                items: &items,
                                name: "test",
                                visible: true,
                                drag_ready: false,
                            },
                        );
                    },
                );
                output.textures_delta.clear();
                assert!(!view.scroll.moving(time));
                for (i, item) in items.iter().enumerate() {
                    let jar = &view.jars[&item.id];
                    let tile = view
                        .grid
                        .rect((i % view.columns) as f32, (i / view.columns) as f32);
                    assert_eq!(jar.plain_x.value(time), tile.min.x);
                    assert_eq!(jar.plain_y.value(time), tile.min.y);
                    assert!(!jar.plain_x.moving(time) && !jar.plain_y.moving(time));
                }
            }
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(640.0, 400.0))),
                    time: Some(2.0),
                    ..Default::default()
                },
                |ui| {
                    view.show(
                        ui,
                        ViewData {
                            items: &items,
                            name: "test",
                            visible: true,
                            drag_ready: false,
                        },
                    );
                },
            );
            output.textures_delta.clear();
            assert!(
                view.jars
                    .values()
                    .any(|jar| jar.plain_x.moving(2.0) || jar.plain_y.moving(2.0))
            );
        }
    }

    #[test]
    fn filename_context_tracks_removal_undo_and_sorting() {
        let items: Vec<_> = ["/draft/report.pdf", "/final/report.pdf"]
            .into_iter()
            .map(|path| {
                Item::new(pantry_core::Content::Reference {
                    path: path.into(),
                    directory: false,
                })
            })
            .collect();
        let mut view = view();
        view.restore(&items);
        assert_eq!(view.jars[&items[0].id].label.secondary, "draft");
        view.sync(&items[..1], 1.0);
        assert!(view.jars[&items[0].id].label.secondary.is_empty());
        view.sync(&items, 1.1);
        assert_eq!(view.jars[&items[0].id].label.secondary, "draft");
        let reversed = [items[1].clone(), items[0].clone()];
        view.sync(&reversed, 2.0);
        assert_eq!(view.jars[&items[0].id].label.secondary, "draft");
        assert_eq!(view.jars[&items[1].id].label.secondary, "final");
    }

    #[test]
    fn portrait_emoji_fit_the_same_square_preview_allocation() {
        for size in [[240, 480], [480, 240], [480, 480]] {
            let filtered = filter_preview(egui::ColorImage::filled(size, Color32::WHITE), 128);
            assert!(filtered.size.iter().all(|&n| n <= 128));
            assert!(filtered.pixels.len() * 4 <= 128 * 128 * 4);
        }
    }
    #[test]
    fn thumbnail_textures_stay_owned_until_renderer_exit() {
        for density in [1.0, 1.5, 2.0, 4.0] {
            assert!(bucket_preview_edge(2.0 * plain::MAX_SQUARE_EDGE * density) <= 512);
        }
        let ctx = egui::Context::default();
        let mut view = view();
        let image = Arc::new(egui::ColorImage::filled([512, 512], Color32::WHITE));
        let weak = Arc::downgrade(&image);
        for _ in 0..40 {
            view.set_preview(&ctx, Uuid::new_v4(), 512, 1, Some(image.clone()));
            // Stand in for the renderer consuming one frame's upload commands.
            ctx.tex_manager().write().take_delta().clear();
        }
        drop(image);
        assert!(
            weak.upgrade().is_none(),
            "the view must not retain CPU thumbnail copies"
        );
        assert_eq!(view.previews.len(), 40);
        view.release_renderer();
        assert!(view.previews.is_empty());
        assert!(view.preview_ids.is_empty());
    }
    #[test]
    fn frosted_previews_remain_owned_until_renderer_exit() {
        let ctx = egui::Context::default();
        let mut view = ShelfView::new(Theme::Dracula);
        let image = Arc::new(egui::ColorImage::filled([512, 512], Color32::WHITE));
        for _ in 0..24 {
            view.set_preview(&ctx, Uuid::new_v4(), 512, 1, Some(image.clone()));
            ctx.tex_manager().write().take_delta().clear();
        }
        assert!(
            view.previews
                .values()
                .all(|preview| preview.blurred.is_some())
        );
        assert_eq!(view.previews.len(), 24);
        view.release_renderer();
        assert!(view.previews.is_empty());
        ctx.tex_manager().write().take_delta().clear();
    }

    #[test]
    fn changed_and_missing_preview_revisions_replace_and_release_textures() {
        let ctx = egui::Context::default();
        let mut view = view();
        let id = Uuid::new_v4();
        view.set_preview(
            &ctx,
            id,
            128,
            1,
            Some(Arc::new(egui::ColorImage::filled([96, 64], Color32::RED))),
        );
        let first = view.previews[&id].texture.as_ref().unwrap().id();
        ctx.tex_manager().write().take_delta().clear();
        assert!(!view.needs_preview(id, 128, 1));
        assert!(view.needs_preview(id, 128, 2));
        view.set_preview(&ctx, id, 128, 2, None);
        let mut delta = ctx.tex_manager().write().take_delta();
        assert!(delta.free.contains(&first));
        delta.clear();
        assert_eq!(view.previews[&id].bytes(), 0);
        assert!(!view.needs_preview(id, 128, 2));
        view.set_preview(
            &ctx,
            id,
            128,
            3,
            Some(Arc::new(egui::ColorImage::filled([96, 64], Color32::BLUE))),
        );
        assert_ne!(view.previews[&id].texture.as_ref().unwrap().id(), first);
        assert!(!view.needs_preview(id, 128, 3));
        view.release_renderer();
        for _ in 0..256 {
            view.set_preview(&ctx, Uuid::new_v4(), 128, 1, None);
        }
        assert_eq!(view.previews.len(), 256);
        assert_eq!(view.previews.values().map(Preview::bytes).sum::<usize>(), 0);
    }
    #[test]
    fn undo_revives_a_departing_jar_without_resetting_its_pose() {
        let items = vec![Item::new(pantry_core::Content::text("restore me").unwrap())];
        let id = items[0].id;
        let mut view = view();
        view.restore(&items);
        view.sync(&[], 1.0);
        view.sync(&[], 1.1);
        let before = view.jars[&id].presence.value(1.1);
        assert!(before > 0.0 && before < 1.0);
        view.sync(&items, 1.1);
        assert!(view.jars[&id].alive);
        assert_eq!(view.jars[&id].presence.value(1.1), before);
        view.sync(&items, 1.6);
        assert_eq!(view.jars[&id].presence.value(1.6), 1.0);
    }
}
