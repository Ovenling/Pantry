//! Shelf color themes.
use egui::Color32;
use serde::{Deserialize, Serialize};
use std::{fmt, str::FromStr};

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Theme {
    #[default]
    Plain,
    Dracula,
    Darcula,
    Catppuccin,
    CatppuccinLatte,
    Nord,
    Gruvbox,
    SolarizedDark,
    TokyoNight,
}

#[derive(Clone, Copy)]
pub struct Palette {
    pub ink: Color32,
    pub paper: Color32,
    pub lid: Color32,
    pub window: Color32,
    pub border: Color32,
    pub accent: Color32,
    pub link: Color32,
}

impl Theme {
    pub const ALL: [Self; 9] = [
        Self::Plain,
        Self::Dracula,
        Self::Darcula,
        Self::Catppuccin,
        Self::CatppuccinLatte,
        Self::Nord,
        Self::Gruvbox,
        Self::SolarizedDark,
        Self::TokyoNight,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::Plain => "plain",
            Self::Dracula => "dracula",
            Self::Darcula => "darcula",
            Self::Catppuccin => "catppuccin",
            Self::CatppuccinLatte => "catppuccin-latte",
            Self::Nord => "nord",
            Self::Gruvbox => "gruvbox",
            Self::SolarizedDark => "solarized-dark",
            Self::TokyoNight => "tokyo-night",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Plain => "Plain",
            Self::Dracula => "Dracula",
            Self::Darcula => "Darcula",
            Self::Catppuccin => "Catppuccin Mocha",
            Self::CatppuccinLatte => "Catppuccin Latte",
            Self::Nord => "Nord",
            Self::Gruvbox => "Gruvbox",
            Self::SolarizedDark => "Solarized Dark",
            Self::TokyoNight => "Tokyo Night",
        }
    }

    pub fn palette(self) -> Palette {
        let colors = match self {
            Self::Plain => [0xf1f3f6, 0xffffff, 0x2a2e34, 0x5c636e, 0xcfd4db, 0x527acb],
            Self::Dracula => [0x282a36, 0x343746, 0xf8f8f2, 0xbfc0d2, 0x55576b, 0xbd93f9],
            Self::Darcula => [0x2b2b2b, 0x3c3f41, 0xf0f0f0, 0xb6b9bb, 0x56595c, 0x6aabef],
            Self::Catppuccin => [0x1e1e2e, 0x313244, 0xcdd6f4, 0xbac2de, 0x585b70, 0xcba6f7],
            Self::CatppuccinLatte => [0xeff1f5, 0xffffff, 0x4c4f69, 0x6c6f85, 0xbcc0cc, 0x8839ef],
            Self::Nord => [0x2e3440, 0x3b4252, 0xeceff4, 0xd8dee9, 0x596579, 0x88c0d0],
            Self::Gruvbox => [0x282828, 0x3c3836, 0xfbf1c7, 0xd5c4a1, 0x665c54, 0xfabd2f],
            Self::SolarizedDark => [0x002b36, 0x073642, 0xeee8d5, 0x93a1a1, 0x586e75, 0x2aa198],
            Self::TokyoNight => [0x1a1b26, 0x24283b, 0xc0caf5, 0xa9b1d6, 0x414868, 0x7aa2f7],
        };
        let [window, paper, ink, lid, border, accent] =
            colors.map(|rgb| Color32::from_rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8));
        let link = match self {
            Self::Plain => 0x245bb5,
            Self::Dracula => 0x8faeff,
            Self::Darcula => 0x6aabef,
            Self::Catppuccin => 0x89b4fa,
            Self::CatppuccinLatte => 0x1e66f5,
            Self::Nord => 0x81a1c1,
            Self::Gruvbox => 0x83a598,
            Self::SolarizedDark => 0x268bd2,
            Self::TokyoNight => 0x7aa2f7,
        };
        Palette {
            ink,
            paper,
            lid,
            window,
            border,
            accent,
            link: Color32::from_rgb((link >> 16) as u8, (link >> 8) as u8, link as u8),
        }
    }
}

impl fmt::Display for Theme {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.id())
    }
}
impl FromStr for Theme {
    type Err = String;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|theme| {
                theme.id().eq_ignore_ascii_case(value) || theme.name().eq_ignore_ascii_case(value)
            })
            .ok_or_else(|| {
                format!(
                    "Unknown theme '{value}'. Choose {}.",
                    Self::ALL.map(Self::id).join(", ")
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stable_theme_names_round_trip_and_reject_paths() {
        for theme in Theme::ALL {
            assert_eq!(theme.id().parse::<Theme>().unwrap(), theme);
        }
        assert!("../custom".parse::<Theme>().is_err());
    }
}
