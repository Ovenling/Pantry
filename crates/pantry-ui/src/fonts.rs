//! Resolve desktop font faces and cache glyph fallbacks without embedding fonts.
use egui::{Context, FontData, FontDefinitions, FontFamily};
use skrifa::MetadataProvider;
use std::{
    collections::HashSet,
    sync::{Arc, Mutex, OnceLock},
};

pub const CONTENT: &str = "system-sans-medium";
pub const LID: &str = "system-sans-black";
pub const SETTINGS_HEADING: &str = "settings-system-semibold";

struct SystemFonts {
    definitions: FontDefinitions,
    checked: HashSet<char>,
}

static FONTS: OnceLock<Result<Mutex<SystemFonts>, String>> = OnceLock::new();

fn cached() -> Result<&'static Mutex<SystemFonts>, String> {
    FONTS
        .get_or_init(|| {
            let mut definitions = FontDefinitions::empty();
            for (name, weight) in [(CONTENT, 500), (LID, 900)] {
                let data = resolve(weight, None)?;
                definitions.font_data.insert(name.into(), Arc::new(data));
                definitions
                    .families
                    .insert(FontFamily::Name(name.into()), vec![name.into()]);
            }
            // egui's implicit proportional/monospace lookups also need a font.
            for family in [FontFamily::Proportional, FontFamily::Monospace] {
                definitions.families.insert(family, vec![CONTENT.into()]);
            }
            Ok(Mutex::new(SystemFonts {
                definitions,
                checked: HashSet::new(),
            }))
        })
        .as_ref()
        .map_err(Clone::clone)
}

pub fn configure(ctx: &Context) -> Result<(), String> {
    let state = cached()?.lock().map_err(|e| e.to_string())?;
    ctx.set_fonts(state.definitions.clone());
    Ok(())
}

/// Resolve the reference's UI family through the host font index, with system
/// fallback when Inter is unavailable. Shelf font choices are independent.
pub fn configure_settings(ctx: &Context) -> Result<(), String> {
    static FACES: OnceLock<Result<[Arc<FontData>; 2], String>> = OnceLock::new();
    let faces = FACES
        .get_or_init(|| {
            Ok([
                Arc::new(resolve_family(400, None, c"Inter")?),
                Arc::new(resolve_family(600, None, c"Inter")?),
            ])
        })
        .as_ref()
        .map_err(Clone::clone)?;
    let mut definitions = cached()?
        .lock()
        .map_err(|error| error.to_string())?
        .definitions
        .clone();
    for (name, face) in ["settings-system-regular", SETTINGS_HEADING]
        .into_iter()
        .zip(faces)
    {
        definitions.font_data.insert(name.into(), face.clone());
        let mut family = definitions.families[&FontFamily::Proportional].clone();
        family.insert(0, name.into());
        definitions
            .families
            .insert(FontFamily::Name(name.into()), family);
    }
    definitions
        .families
        .get_mut(&FontFamily::Proportional)
        .expect("system proportional family")
        .insert(0, "settings-system-regular".into());
    ctx.set_fonts(definitions);

    Ok(())
}

pub fn prepare() -> Result<(), String> {
    cached().map(|_| ())
}

/// Run once for each new jar title. Only missing characters trigger a system
/// lookup; fallbacks and font bytes survive window hide/show in this process.
pub fn ensure_text(ctx: &Context, text: &str) {
    let Ok(cache) = cached() else { return };
    let Ok(mut state) = cache.lock() else { return };
    let mut changed = false;
    for c in text.chars().filter(|c| !c.is_control()) {
        if !state.checked.insert(c) {
            continue;
        }
        let family = &state.definitions.families[&FontFamily::Name(CONTENT.into())];
        if family
            .iter()
            .any(|name| covers(&state.definitions.font_data[name], c))
        {
            continue;
        }
        if let Ok(data) = resolve(500, Some(c)) {
            let name = format!("system-fallback-{}", state.definitions.font_data.len());
            state
                .definitions
                .font_data
                .insert(name.clone(), Arc::new(data));
            for family in [
                FontFamily::Name(CONTENT.into()),
                FontFamily::Proportional,
                FontFamily::Monospace,
            ] {
                state
                    .definitions
                    .families
                    .get_mut(&family)
                    .unwrap()
                    .push(name.clone());
            }
            changed = true;
        }
    }
    if changed {
        ctx.set_fonts(state.definitions.clone());
        ctx.request_discard("Load system fallback font for new jar text");
    }
}

fn covers(data: &FontData, c: char) -> bool {
    face_covers(data.font.as_ref().as_ref(), data.index, c)
}

fn face_covers(bytes: &[u8], index: u32, c: char) -> bool {
    skrifa::FontRef::from_index(bytes, index).is_ok_and(|font| {
        font.charmap().map(c).is_some_and(|glyph| {
            // egui's glyph rasterizer consumes outlines. A bitmap-only
            // emoji face can claim coverage but would render blank text.
            c.is_whitespace() || font.outline_glyphs().get(glyph).is_some()
        })
    })
}

fn with_weight(mut data: FontData, weight: u16) -> FontData {
    if let Some(axis) = data.variation_axes().iter().find(|axis| axis.tag == "wght") {
        data.tweak.coords.push(
            "wght",
            f32::from(weight).clamp(axis.range.min, axis.range.max),
        );
    }
    data
}

#[cfg(target_os = "linux")]
fn resolve(weight: u16, character: Option<char>) -> Result<FontData, String> {
    resolve_family(weight, character, c"sans-serif")
}

#[cfg(target_os = "linux")]
fn resolve_family(
    weight: u16,
    character: Option<char>,
    family: &std::ffi::CStr,
) -> Result<FontData, String> {
    use fontconfig::{
        CharSet, FC_FAMILY, FC_SLANT, FC_SLANT_ROMAN, FC_STYLE, FC_WEIGHT, FC_WEIGHT_BLACK,
        FC_WEIGHT_DEMIBOLD, FC_WEIGHT_MEDIUM, FC_WEIGHT_REGULAR, Fontconfig, Pattern,
    };
    let fc = Fontconfig::new().ok_or("Fontconfig initialization failed")?;
    let mut query = Pattern::new(&fc);
    query.add_string(FC_FAMILY, family);
    query.add_integer(FC_SLANT, FC_SLANT_ROMAN);
    query.add_integer(
        FC_WEIGHT,
        if weight == 900 {
            FC_WEIGHT_BLACK
        } else if weight == 600 {
            FC_WEIGHT_DEMIBOLD
        } else if weight == 400 {
            FC_WEIGHT_REGULAR
        } else {
            FC_WEIGHT_MEDIUM
        },
    );
    if let Some(c) = character {
        let mut charset = CharSet::new(&fc);
        charset.add_char(c);
        query.add_charset(charset);
    }
    // Ask Fontconfig which faces cover a missing character before opening
    // files. Sort(false) may list thousands of unrelated faces on a desktop.
    let covering: Option<HashSet<_>> = character.map(|c| {
        let mut coverage = Pattern::new(&fc);
        let mut charset = CharSet::new(&fc);
        charset.add_char(c);
        coverage.add_charset(charset);
        fontconfig::list_fonts(&coverage, None)
            .iter()
            .filter_map(|font| {
                Some((
                    font.filename()?.to_owned(),
                    font.face_index().unwrap_or(0) as u32 & 0xffff,
                ))
            })
            .collect()
    });
    // Sorting handles an empty font installation without FontMatch's null result.
    // Do not trim fallback candidates by coverage: an earlier bitmap-only face
    // can claim a character while egui needs a later face with an outline.
    let matches = query.sort_fonts(character.is_none());
    for pattern in matches.iter() {
        let Some(path) = pattern.filename() else {
            continue;
        };
        let index = pattern.face_index().unwrap_or(0) as u32 & 0xffff;
        if covering
            .as_ref()
            .is_some_and(|faces| !faces.contains(&(path.to_owned(), index)))
        {
            continue;
        }
        let Ok(bytes) = std::fs::read(path) else {
            continue;
        };
        let mut data = FontData::from_owned(bytes);
        // Fontconfig packs a variable font's named instance into the high bits.
        // egui takes the collection face separately from variation coordinates.
        data.index = index;
        if !covers(&data, character.unwrap_or('A')) {
            continue;
        }
        if character.is_none() {
            eprintln!(
                "pantry: System sans-serif {weight}: {} ({}).",
                pattern.get_string(FC_FAMILY).unwrap_or("unknown family"),
                pattern
                    .get_string(FC_STYLE)
                    .unwrap_or("closest installed weight"),
            );
        }
        return Ok(with_weight(data, weight));
    }
    Err(
        "No usable system sans-serif font found; install a desktop font and check Fontconfig."
            .into(),
    )
}

/// The UI and SVG file previews share an index of installed faces.
/// Keep only metadata here. egui owns the bytes of the faces it uses.
#[cfg(windows)]
pub fn windows_fonts() -> &'static Arc<resvg::usvg::fontdb::Database> {
    use resvg::usvg::fontdb::{Database, Family, Query};

    static DATABASE: OnceLock<Arc<Database>> = OnceLock::new();
    DATABASE.get_or_init(|| {
        let mut database = Database::new();
        database.load_system_fonts();
        let sans = database
            .query(&Query {
                families: &[
                    Family::Name("Segoe UI"),
                    Family::Name("Arial"),
                    Family::Name("Tahoma"),
                    Family::SansSerif,
                ],
                ..Query::default()
            })
            .and_then(|id| database.face(id))
            .or_else(|| database.faces().next())
            .and_then(|face| face.families.first())
            .map(|(name, _)| name.clone());
        if let Some(name) = sans {
            database.set_sans_serif_family(name);
        }
        Arc::new(database)
    })
}

#[cfg(windows)]
fn resolve(weight: u16, character: Option<char>) -> Result<FontData, String> {
    resolve_family(weight, character, c"Segoe UI")
}

#[cfg(windows)]
fn resolve_family(
    weight: u16,
    character: Option<char>,
    family: &std::ffi::CStr,
) -> Result<FontData, String> {
    use resvg::usvg::fontdb::{Family, Query, Style, Weight};

    let database = windows_fonts();
    let preferred = database.query(&Query {
        families: &[
            Family::Name(family.to_str().map_err(|e| e.to_string())?),
            Family::Name("Segoe UI"),
            Family::SansSerif,
        ],
        weight: Weight(weight),
        ..Query::default()
    });
    let glyph = character.unwrap_or('A');
    let others = database
        .faces()
        .filter(|face| face.style == Style::Normal && Some(face.id) != preferred);
    for id in preferred.into_iter().chain(others.map(|face| face.id)) {
        let data = database.with_face_data(id, |bytes, index| {
            if !face_covers(bytes, index, glyph) {
                return None;
            }
            let mut data = FontData::from_owned(bytes.to_vec());
            data.index = index;
            Some(data)
        });
        if let Some(Some(data)) = data {
            return Ok(with_weight(data, weight));
        }
    }
    Err("No installed outline font covers the requested text.".into())
}

#[cfg(not(any(target_os = "linux", windows)))]
fn resolve(_: u16, _: Option<char>) -> Result<FontData, String> {
    Err("System font discovery requires Linux or Windows.".into())
}

#[cfg(not(any(target_os = "linux", windows)))]
fn resolve_family(_: u16, _: Option<char>, _: &std::ffi::CStr) -> Result<FontData, String> {
    Err("System font discovery requires Linux or Windows.".into())
}

#[cfg(all(test, target_os = "linux"))]
mod settings_tests {
    use super::*;

    #[test]
    #[ignore = "requires a system CJK outline font; run explicitly in native qualification"]
    fn reopened_settings_adopts_a_fallback_discovered_after_first_open() {
        fn has_cjk(context: &Context) -> bool {
            let mut output = context.run_ui(egui::RawInput::default(), |ui| {
                ui.label("Font coverage");
            });
            output.textures_delta.clear();
            context.fonts_mut(|fonts| fonts.has_glyph(&egui::FontId::proportional(16.0), '漢'))
        }
        let first = Context::default();
        configure_settings(&first).unwrap();
        assert!(
            !has_cjk(&first),
            "fixture must begin before CJK fallback discovery"
        );
        let shelf = Context::default();
        configure(&shelf).unwrap();
        ensure_text(&shelf, "漢");
        assert!(
            has_cjk(&shelf),
            "native fixture requires a CJK outline font"
        );
        let reopened = Context::default();
        configure_settings(&reopened).unwrap();
        assert!(
            has_cjk(&reopened),
            "reopened Settings lost the later-discovered fallback"
        );
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;

    #[test]
    fn shelf_and_settings_weights_have_usable_outlines() {
        prepare().unwrap();
        configure_settings(&Context::default()).unwrap();
        for weight in [400, 500, 600, 900] {
            let font = resolve(weight, None).unwrap();
            assert!(covers(&font, 'A'));
        }
        let cyrillic = resolve(500, Some('Я')).unwrap();
        assert!(covers(&cyrillic, 'Я'));
    }
}
