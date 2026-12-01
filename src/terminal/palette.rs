//! Mapping from [`Style`] colors to concrete RGB.

use super::formatting::{Color, Style};

pub type Rgb = [u8; 3];

/// A named built-in palette constructor.
pub type Preset = (&'static str, fn() -> Palette);

/// The configurable color scheme.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Palette {
    /// ANSI colors 0–15 (normal 0–7, bright 8–15).
    pub ansi: [Rgb; 16],
    pub foreground: Rgb,
    pub background: Rgb,
    /// Show bold text in colors 0–7 as the bright variant (8–15), as
    /// traditional MUD clients and terminals do.
    pub bold_is_bright: bool,
}

impl Default for Palette {
    fn default() -> Self {
        Self::mudforge()
    }
}

impl Palette {
    /// Built-in palettes by display name.
    pub const PRESETS: [Preset; 2] = [("MUDforge", Palette::mudforge), ("xterm", Palette::xterm)];

    /// The default: the usual ANSI hues, brightened where xterm's are hard
    /// to read on a dark background (blue especially).
    pub fn mudforge() -> Self {
        Self {
            ansi: [
                [46, 52, 54],
                [220, 50, 47],
                [80, 200, 60],
                [215, 175, 0],
                [70, 130, 230],
                [190, 80, 200],
                [40, 180, 190],
                [200, 200, 200],
                [110, 110, 110],
                [255, 85, 85],
                [100, 240, 100],
                [255, 235, 90],
                [110, 160, 255],
                [240, 120, 240],
                [90, 230, 240],
                [255, 255, 255],
            ],
            foreground: [204, 204, 204],
            background: [12, 12, 12],
            bold_is_bright: true,
        }
    }

    /// xterm's default colors.
    pub fn xterm() -> Self {
        Self {
            ansi: [
                [0, 0, 0],
                [205, 0, 0],
                [0, 205, 0],
                [205, 205, 0],
                [0, 0, 238],
                [205, 0, 205],
                [0, 205, 205],
                [229, 229, 229],
                [127, 127, 127],
                [255, 0, 0],
                [0, 255, 0],
                [255, 255, 0],
                [92, 92, 255],
                [255, 0, 255],
                [0, 255, 255],
                [255, 255, 255],
            ],
            foreground: [204, 204, 204],
            background: [12, 12, 12],
            bold_is_bright: true,
        }
    }

    /// The RGB value of a 256-color index.
    pub fn indexed(&self, index: u8) -> Rgb {
        match index {
            0..=15 => self.ansi[usize::from(index)],
            16..=231 => {
                const LEVELS: [u8; 6] = [0, 95, 135, 175, 215, 255];
                let i = index - 16;
                [
                    LEVELS[usize::from(i / 36)],
                    LEVELS[usize::from(i / 6 % 6)],
                    LEVELS[usize::from(i % 6)],
                ]
            }
            232..=255 => {
                let level = 8 + 10 * (index - 232);
                [level; 3]
            }
        }
    }

    /// Final colors for a style, with bold-as-bright, dim, inverse and
    /// hidden applied.
    pub fn resolve(&self, style: &Style) -> ResolvedColors {
        let mut fg = match style.fg {
            Color::Default => self.foreground,
            Color::Indexed(i) if i < 8 && style.bold && self.bold_is_bright => self.indexed(i + 8),
            Color::Indexed(i) => self.indexed(i),
            Color::Rgb(r, g, b) => [r, g, b],
        };
        let mut bg = match style.bg {
            Color::Default => None,
            Color::Indexed(i) => Some(self.indexed(i)),
            Color::Rgb(r, g, b) => Some([r, g, b]),
        };
        if style.dim {
            fg = blend(fg, bg.unwrap_or(self.background));
        }
        if style.inverse {
            let old_fg = fg;
            fg = bg.unwrap_or(self.background);
            bg = Some(old_fg);
        }
        if style.hidden {
            fg = bg.unwrap_or(self.background);
        }
        ResolvedColors { fg, bg }
    }
}

/// Concrete colors for a run of text. `bg` is `None` for the default
/// background (nothing extra to paint).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResolvedColors {
    pub fg: Rgb,
    pub bg: Option<Rgb>,
}

/// Halfway between two colors.
fn blend(a: Rgb, b: Rgb) -> Rgb {
    let mix = |x: u8, y: u8| ((u16::from(x) + u16::from(y)) / 2) as u8;
    [mix(a[0], b[0]), mix(a[1], b[1]), mix(a[2], b[2])]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn color_cube_and_grayscale() {
        let p = Palette::default();
        assert_eq!(p.indexed(1), p.ansi[1]);
        assert_eq!(p.indexed(16), [0, 0, 0]);
        assert_eq!(p.indexed(196), [255, 0, 0]);
        assert_eq!(p.indexed(21), [0, 0, 255]);
        assert_eq!(p.indexed(231), [255, 255, 255]);
        assert_eq!(p.indexed(232), [8, 8, 8]);
        assert_eq!(p.indexed(255), [238, 238, 238]);
    }

    #[test]
    fn bold_is_bright() {
        let mut p = Palette::default();
        let style = Style {
            fg: Color::Indexed(1),
            bold: true,
            ..Style::default()
        };
        assert_eq!(p.resolve(&style).fg, p.ansi[9]);
        p.bold_is_bright = false;
        assert_eq!(p.resolve(&style).fg, p.ansi[1]);
    }

    #[test]
    fn inverse_and_hidden() {
        let p = Palette::default();
        let inverse = Style {
            inverse: true,
            ..Style::default()
        };
        assert_eq!(
            p.resolve(&inverse),
            ResolvedColors {
                fg: p.background,
                bg: Some(p.foreground),
            }
        );
        let hidden = Style {
            hidden: true,
            ..Style::default()
        };
        assert_eq!(p.resolve(&hidden).fg, p.background);
    }

    #[test]
    fn truecolor_passes_through() {
        let p = Palette::default();
        let style = Style {
            fg: Color::Rgb(1, 2, 3),
            bg: Color::Rgb(4, 5, 6),
            ..Style::default()
        };
        assert_eq!(
            p.resolve(&style),
            ResolvedColors {
                fg: [1, 2, 3],
                bg: Some([4, 5, 6]),
            }
        );
    }
}
