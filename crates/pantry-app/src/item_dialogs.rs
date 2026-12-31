//! Small shelf dialogs; filesystem and portal work stay off the render thread.
use crate::{
    file_chooser::FileChooser,
    shelf_transfer::{Outcome, Wake},
};
use pantry_core::{Content, FileExtension, Item};
use std::{path::PathBuf, sync::mpsc};
use uuid::Uuid;

pub enum DialogCommand {
    Transfer {
        destination: String,
        items: Vec<Item>,
        moving: bool,
    },
    Relink {
        id: Uuid,
        path: PathBuf,
    },
    SetFileExtension {
        id: Uuid,
        extension: Option<FileExtension>,
    },
}

#[cfg(test)]
#[path = "item_dialogs_tests.rs"]
mod tests;

enum Body {
    Transfer {
        items: Vec<Item>,
        moving: bool,
        names: Vec<String>,
        selected: Option<String>,
        loading: Option<mpsc::Receiver<Result<Vec<String>, String>>>,
    },
    Locate {
        id: Uuid,
        original: PathBuf,
        directory: bool,
        text: String,
        chosen: Option<PathBuf>,
        picker: Option<FileChooser>,
    },
    FileExtension {
        id: Uuid,
        original: Option<FileExtension>,
        text: String,
    },
}

pub struct Dialog {
    body: Body,
    error: Option<String>,
    pending: Option<mpsc::Receiver<Outcome>>,
    wake: Wake,
    warning_icon: Option<egui::TextureHandle>,
    focus_primary: bool,
    last_viewport: Option<egui::Vec2>,
}

impl Dialog {
    pub fn transfer(items: Vec<Item>, moving: bool, source: &str, wake: Wake) -> Self {
        let (tx, rx) = mpsc::channel();
        let source = source.to_owned();
        let repaint = wake.clone();
        let start = std::thread::Builder::new()
            .name("pantry-destinations".into())
            .spawn(move || {
                let result = crate::existing_shelves()
                    .map(|names| names.into_iter().filter(|name| name != &source).collect());
                let _ = tx.send(result);
                repaint();
            });
        Self {
            body: Body::Transfer {
                items,
                moving,
                names: Vec::new(),
                selected: None,
                loading: Some(rx),
            },
            error: start.err().map(|error| error.to_string()),
            pending: None,
            wake,
            warning_icon: None,
            focus_primary: false,
            last_viewport: None,
        }
    }

    pub fn locate(item: &Item, wake: Wake) -> Option<Self> {
        let Content::Reference { path, directory } = &item.content else {
            return None;
        };
        Some(Self {
            body: Body::Locate {
                id: item.id,
                original: path.clone(),
                directory: *directory,
                text: String::new(),
                chosen: None,
                picker: None,
            },
            error: None,
            pending: None,
            wake,
            warning_icon: None,
            focus_primary: true,
            last_viewport: None,
        })
    }

    pub fn file_extension(item: &Item, wake: Wake) -> Option<Self> {
        let original = match &item.content {
            Content::Text(_) => None,
            Content::TextFile { extension, .. } => Some(extension.clone()),
            _ => return None,
        };
        let text = original
            .as_ref()
            .map_or_else(String::new, |extension| format!(".{}", extension.as_str()));
        Some(Self {
            body: Body::FileExtension {
                id: item.id,
                original,
                text,
            },
            error: None,
            pending: None,
            wake,
            warning_icon: None,
            focus_primary: true,
            last_viewport: None,
        })
    }

    pub fn pending(&mut self, receiver: mpsc::Receiver<Outcome>) {
        self.pending = Some(receiver);
        self.error = None;
    }

    pub fn fail(&mut self, error: String) {
        self.error = Some(error);
    }

    pub fn poll(&mut self) -> Option<Outcome> {
        match &mut self.body {
            Body::Transfer { names, loading, .. } => {
                if let Some(receiver) = loading {
                    match receiver.try_recv() {
                        Ok(Ok(found)) => {
                            *names = found;
                            *loading = None;
                        }
                        Ok(Err(error)) => {
                            self.error = Some(error);
                            *loading = None;
                        }
                        Err(mpsc::TryRecvError::Disconnected) => {
                            self.error = Some("Could not load saved shelves.".into());
                            *loading = None;
                        }
                        Err(mpsc::TryRecvError::Empty) => {}
                    }
                }
            }
            Body::Locate {
                text,
                chosen,
                picker,
                ..
            } => {
                if let Some(result) = picker.as_ref().and_then(FileChooser::poll) {
                    *picker = None;
                    self.focus_primary = true;
                    match result {
                        Ok(Some(path)) => {
                            *text = path.to_string_lossy().into_owned();
                            *chosen = Some(path);
                            self.error = None;
                        }
                        Ok(None) => {}
                        Err(error) => {
                            self.error =
                                Some(format!("{error} You can enter the replacement path below."))
                        }
                    }
                }
            }
            Body::FileExtension { .. } => {}
        }
        if let Some(receiver) = &self.pending {
            let result = match receiver.try_recv() {
                Ok(result) => result,
                Err(mpsc::TryRecvError::Empty) => return None,
                Err(mpsc::TryRecvError::Disconnected) => {
                    Err("The action stopped before confirming completion.".into())
                }
            };
            self.pending = None;
            if let Err(error) = &result {
                self.error = Some(error.clone());
            }
            return Some(result);
        }
        None
    }

    /// Returns whether the dialog closed and an explicitly submitted action.
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        theme: pantry_ui::Theme,
    ) -> (bool, Option<DialogCommand>) {
        let palette = theme.palette();
        let busy = self.pending.is_some();
        let locating = matches!(self.body, Body::Locate { .. });
        let viewport_changed = locating
            && self
                .last_viewport
                .replace(ctx.content_rect().size())
                .is_some_and(|previous| previous != ctx.content_rect().size());
        if locating && self.warning_icon.is_none() {
            let svg = if matches!(
                self.body,
                Body::Locate {
                    directory: true,
                    ..
                }
            ) {
                include_str!("../../../assets/lucide/folder-x.svg")
            } else {
                include_str!("../../../assets/lucide/file-exclamation-point.svg")
            };
            let svg = svg.replace("currentColor", "white");
            let tree = resvg::usvg::Tree::from_str(&svg, &resvg::usvg::Options::default())
                .expect("bundled Lucide icon");
            let mut pixels = resvg::tiny_skia::Pixmap::new(96, 96).unwrap();
            resvg::render(
                &tree,
                resvg::tiny_skia::Transform::from_scale(4.0, 4.0),
                &mut pixels.as_mut(),
            );
            self.warning_icon = Some(ctx.load_texture(
                "pantry-missing-reference",
                egui::ColorImage::from_rgba_premultiplied([96, 96], pixels.data()),
                egui::TextureOptions::LINEAR,
            ));
        }
        if locating && busy {
            self.focus_primary = true;
        }
        let mut cancel = false;
        let mut command = None;
        let modal = egui::Modal::new(egui::Id::unique("pantry-item-action"))
            .backdrop_color(egui::Color32::from_black_alpha(if locating {
                70
            } else {
                100
            }))
            .frame(
                egui::Frame::popup(&ctx.style_of(egui::Theme::Light))
                    .fill(if locating {
                        palette.window
                    } else {
                        palette.paper
                    })
                    .stroke(egui::Stroke::new(1.0, palette.border))
                    .corner_radius(10)
                    .inner_margin(if locating { 20 } else { 14 }),
            )
            .show(ctx, |ui| {
                let width = if locating {
                    (ctx.content_rect().width() - 64.0).clamp(112.0, 424.0)
                } else {
                    (ctx.content_rect().width() - 56.0).clamp(112.0, 360.0)
                };
                ui.set_width(width);
                let dark = u16::from(palette.paper.r())
                    + u16::from(palette.paper.g())
                    + u16::from(palette.paper.b())
                    < 384;
                *ui.visuals_mut() = if dark {
                    egui::Visuals::dark()
                } else {
                    egui::Visuals::light()
                };
                ui.visuals_mut().override_text_color = Some(palette.ink);
                ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
                if locating {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    ui.spacing_mut().button_padding = egui::vec2(10.0, 4.0);
                    let visuals = ui.visuals_mut();
                    visuals.weak_text_color = Some(palette.lid);
                    visuals.text_edit_bg_color = Some(if dark {
                        let inset = palette.window.gamma_multiply(0.7);
                        egui::Color32::from_rgb(inset.r(), inset.g(), inset.b())
                    } else {
                        palette.paper
                    });
                    visuals.selection.stroke = egui::Stroke::new(1.5, palette.accent);
                    visuals.widgets.noninteractive.bg_stroke =
                        egui::Stroke::new(1.0, palette.border);
                    for widget in [
                        &mut visuals.widgets.inactive,
                        &mut visuals.widgets.hovered,
                        &mut visuals.widgets.active,
                    ] {
                        widget.bg_fill = palette.window;
                        widget.weak_bg_fill = palette.window;
                        widget.bg_stroke = egui::Stroke::new(1.0, palette.border);
                        widget.fg_stroke = egui::Stroke::new(1.0, palette.ink);
                        widget.corner_radius = egui::CornerRadius::same(5);
                        widget.expansion = 0.0;
                    }
                    ui.visuals_mut().widgets.hovered.bg_stroke =
                        egui::Stroke::new(1.0, palette.accent);
                }
                let title = match &self.body {
                    Body::Transfer { moving: true, .. } => "Move to shelf",
                    Body::Transfer { .. } => "Copy to shelf",
                    Body::Locate { .. } => "Locate replacement",
                    Body::FileExtension { original: None, .. } => "Use as file",
                    Body::FileExtension { .. } => "Change extension",
                };
                let mut submitted = false;
                let mut can_submit = false;
                let mut file_extension = None;
                egui::ScrollArea::vertical()
                    .max_height(
                        (ctx.content_rect().height() - if locating { 112.0 } else { 100.0 })
                            .max(32.0),
                    )
                    .show(ui, |ui| {
                        ui.set_width(width);
                        if locating {
                            ui.label(
                                egui::RichText::new(title)
                                    .size(if width < 260.0 { 18.0 } else { 20.0 })
                                    .family(egui::FontFamily::Name("system-sans-black".into())),
                            );
                        } else {
                            ui.heading(title);
                        }
                        ui.add_enabled_ui(!busy, |ui| match &mut self.body {
                            Body::Transfer {
                                items,
                                names,
                                selected,
                                loading,
                                ..
                            } => {
                                ui.label(format!(
                                    "{} selected {}",
                                    items.len(),
                                    if items.len() == 1 { "item" } else { "items" }
                                ));
                                if loading.is_some() {
                                    ui.label("Loading shelves…");
                                } else if names.is_empty() {
                                    ui.label("Create another shelf to use as a destination.");
                                } else {
                                    for name in names {
                                        if ui
                                            .add(
                                                egui::Button::selectable(
                                                    selected.as_ref() == Some(name),
                                                    name.as_str(),
                                                )
                                                .wrap(),
                                            )
                                            .clicked()
                                        {
                                            *selected = Some(name.clone());
                                        }
                                    }
                                }
                                can_submit = selected.is_some() && !items.is_empty();
                            }
                            Body::Locate {
                                original,
                                directory,
                                text,
                                chosen,
                                picker,
                                ..
                            } => {
                                ui.add_space(4.0);
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(if *directory {
                                            "Choose a new folder for this shelf item."
                                        } else {
                                            "Choose a new file for this shelf item."
                                        })
                                        .size(14.0)
                                        .color(palette.lid),
                                    )
                                    .wrap(),
                                );
                                ui.add_space(14.0);
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 12.0;
                                    let warning = if dark {
                                        egui::Color32::from_rgb(239, 181, 88)
                                    } else {
                                        egui::Color32::from_rgb(150, 96, 12)
                                    };
                                    ui.add(
                                        egui::Image::from_texture((
                                            self.warning_icon.as_ref().unwrap().id(),
                                            egui::vec2(24.0, 24.0),
                                        ))
                                        .tint(warning)
                                        .alt_text(
                                            if *directory {
                                                "Missing folder"
                                            } else {
                                                "Missing file"
                                            },
                                        ),
                                    );
                                    ui.vertical(|ui| {
                                        ui.set_width((width - 36.0).max(1.0));
                                        ui.add(
                                            egui::Label::new(
                                                egui::RichText::new(
                                                    original
                                                        .file_name()
                                                        .unwrap_or(original.as_os_str())
                                                        .to_string_lossy(),
                                                )
                                                .size(15.0)
                                                .family(egui::FontFamily::Name(
                                                    "system-sans-black".into(),
                                                )),
                                            )
                                            .wrap(),
                                        );
                                        ui.add_space(4.0);
                                        ui.add(
                                            egui::Label::new(
                                                egui::RichText::new(original.to_string_lossy())
                                                    .size(13.0)
                                                    .color(palette.lid),
                                            )
                                            .wrap(),
                                        );
                                    });
                                });
                                ui.add_space(14.0);
                                let label = ui.label(
                                    egui::RichText::new(if *directory {
                                        "Replacement folder"
                                    } else {
                                        "Replacement file"
                                    })
                                    .size(14.0),
                                );
                                ui.add_space(6.0);
                                let stacked = width < 260.0;
                                let layout = if stacked {
                                    egui::Layout::top_down(egui::Align::Min)
                                } else {
                                    egui::Layout::left_to_right(egui::Align::Center)
                                };
                                let mut browse_clicked = false;
                                ui.allocate_ui_with_layout(
                                    egui::vec2(width, if stacked { 66.0 } else { 30.0 }),
                                    layout,
                                    |ui| {
                                        ui.spacing_mut().item_spacing.y = 6.0;
                                        let input = ui
                                            .add_sized(
                                                egui::vec2(
                                                    if stacked { width } else { width - 96.0 },
                                                    30.0,
                                                ),
                                                egui::TextEdit::singleline(text)
                                                    .font(egui::FontId::proportional(14.0))
                                                    .background_color(
                                                        ui.visuals().text_edit_bg_color(),
                                                    )
                                                    .margin(egui::vec2(8.0, 5.0))
                                                    .hint_text(if *directory {
                                                        "Paste a folder path"
                                                    } else {
                                                        "Paste a file path"
                                                    }),
                                            )
                                            .labelled_by(label.id);
                                        if input.changed() {
                                            *chosen = None;
                                        }
                                        submitted = input.lost_focus()
                                            && ui.input(|i| i.key_pressed(egui::Key::Enter));
                                        let browse = ui
                                            .add_enabled_ui(picker.is_none(), |ui| {
                                                ui.add_sized(
                                                    egui::vec2(88.0, 30.0),
                                                    egui::Button::new(
                                                        egui::RichText::new(if picker.is_some() {
                                                            "Choosing…"
                                                        } else {
                                                            "Browse…"
                                                        })
                                                        .size(14.0),
                                                    ),
                                                )
                                            })
                                            .inner;
                                        let focus_primary = self.focus_primary && browse.enabled();
                                        if focus_primary {
                                            browse.request_focus();
                                            self.focus_primary = false;
                                        }
                                        if browse.has_focus() {
                                            if focus_primary
                                                || browse.gained_focus()
                                                || viewport_changed
                                            {
                                                browse.scroll_to_me_animation(
                                                    None,
                                                    egui::style::ScrollAnimation::none(),
                                                );
                                            }
                                            ui.painter().rect_stroke(
                                                browse.rect,
                                                5.0,
                                                ui.visuals().selection.stroke,
                                                egui::StrokeKind::Outside,
                                            );
                                        }
                                        browse_clicked = browse.clicked();
                                    },
                                );
                                if browse_clicked {
                                    match FileChooser::start(*directory, self.wake.clone()) {
                                        Ok(job) => {
                                            *picker = Some(job);
                                            self.error = None;
                                        }
                                        Err(error) => self.error = Some(error),
                                    }
                                }
                                can_submit = !text.is_empty() && picker.is_none();
                            }
                            Body::FileExtension { original, text, .. } => {
                                let label = ui.label("Extension");
                                let input = ui
                                    .add(
                                        egui::TextEdit::singleline(text)
                                            .desired_width(width)
                                            .hint_text("e.g. .json"),
                                    )
                                    .labelled_by(label.id);
                                if self.focus_primary && input.enabled() {
                                    input.request_focus();
                                    self.focus_primary = false;
                                }
                                submitted = input.lost_focus()
                                    && ui.input(|i| i.key_pressed(egui::Key::Enter));
                                let parsed = if text.trim().is_empty() {
                                    Ok(None)
                                } else {
                                    text.parse::<FileExtension>().map(Some)
                                };
                                match parsed {
                                    Ok(extension) => {
                                        if let Some(extension) = &extension {
                                            ui.label(format!(
                                                "Copies and drags as {}",
                                                extension.file_name()
                                            ));
                                        } else {
                                            ui.label("Copies and drags as text.");
                                        }
                                        can_submit = extension != *original;
                                        file_extension = extension;
                                    }
                                    Err(error) => {
                                        ui.colored_label(
                                            ui.visuals().error_fg_color,
                                            error.to_string(),
                                        );
                                    }
                                }
                            }
                        });
                        if let Some(error) = &self.error {
                            if locating {
                                ui.add_space(10.0);
                            }
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(error).color(ui.visuals().error_fg_color),
                                )
                                .wrap(),
                            );
                        }
                        if busy {
                            if locating {
                                ui.add_space(10.0);
                            }
                            ui.label("Saving…");
                        }
                    });
                if locating {
                    ui.add_space(14.0);
                    ui.add(egui::Separator::default().spacing(1.0));
                    ui.add_space(10.0);
                }
                ui.horizontal(|ui| {
                    let button_width = if locating {
                        ((width - 8.0) / 2.0).min(92.0)
                    } else {
                        (width - 8.0) / 2.0
                    };
                    let size = egui::vec2(button_width, if locating { 28.0 } else { 32.0 });
                    if locating {
                        ui.add_space((width - 2.0 * button_width - 8.0).max(0.0));
                    }
                    cancel = ui
                        .add_sized(
                            size,
                            egui::Button::new(
                                egui::RichText::new(if busy { "Close" } else { "Cancel" })
                                    .size(14.0),
                            ),
                        )
                        .clicked();
                    let label = match self.body {
                        Body::Transfer { moving: true, .. } => "Move",
                        Body::Transfer { .. } => "Copy",
                        Body::Locate { .. } => "Replace",
                        Body::FileExtension { .. } => "Apply",
                    };
                    submitted |= ui
                        .add_enabled_ui(can_submit && !busy, |ui| {
                            let mut button =
                                egui::Button::new(egui::RichText::new(label).size(14.0));
                            if locating && can_submit && !busy {
                                button = egui::Button::new(
                                    egui::RichText::new(label).size(14.0).color(if dark {
                                        egui::Color32::BLACK
                                    } else {
                                        egui::Color32::WHITE
                                    }),
                                )
                                .fill(palette.accent);
                            }
                            ui.add_sized(size, button)
                        })
                        .inner
                        .clicked();
                });
                if submitted && can_submit && !busy {
                    command = Some(match &self.body {
                        Body::Transfer {
                            items,
                            moving,
                            selected,
                            ..
                        } => DialogCommand::Transfer {
                            destination: selected.clone().expect("enabled destination"),
                            items: items.clone(),
                            moving: *moving,
                        },
                        Body::Locate {
                            id, text, chosen, ..
                        } => DialogCommand::Relink {
                            id: *id,
                            path: chosen.clone().unwrap_or_else(|| PathBuf::from(text)),
                        },
                        Body::FileExtension { id, .. } => DialogCommand::SetFileExtension {
                            id: *id,
                            extension: file_extension,
                        },
                    });
                }
            });
        (cancel || modal.should_close(), command)
    }
}
