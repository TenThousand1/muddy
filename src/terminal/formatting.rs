//! Text attributes and SGR (Select Graphic Rendition) handling.

/// A color as the server specified it. Turned into RGB by a
/// [`Palette`](super::Palette) at render time, so palettes can change.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Color {
    /// The palette's default foreground/background.
    #[default]
    Default,
    /// 0–15: the 16 ANSI colors; 16–255: the xterm 256-color table.
    Indexed(u8),
    /// 24-bit truecolor.
    Rgb(u8, u8, u8),
}

/// The attributes of a run of text.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Style {
    pub fg: Color,
    pub bg: Color,
    pub bold: bool,
    pub dim: bool,
    pub italic: bool,
    pub underline: bool,
    pub blink: bool,
    pub inverse: bool,
    pub hidden: bool,
    pub strikethrough: bool,
}

impl Style {
    /// Applies an SGR sequence (as parsed by
    /// [`AnsiParser`](super::AnsiParser)). Unknown codes are ignored.
    pub fn apply_sgr(&mut self, params: &[Vec<u16>]) {
        let mut i = 0;
        while i < params.len() {
            let group = &params[i];
            let code = group.first().copied().unwrap_or(0);
            match code {
                0 => *self = Self::default(),
                1 => self.bold = true,
                2 => self.dim = true,
                3 => self.italic = true,
                // `4:0` turns underline off; other `4:n` styles are drawn as underline.
                4 => self.underline = group.get(1) != Some(&0),
                5 | 6 => self.blink = true,
                7 => self.inverse = true,
                8 => self.hidden = true,
                9 => self.strikethrough = true,
                21 => self.underline = true, // double underline
                22 => {
                    self.bold = false;
                    self.dim = false;
                }
                23 => self.italic = false,
                24 => self.underline = false,
                25 => self.blink = false,
                27 => self.inverse = false,
                28 => self.hidden = false,
                29 => self.strikethrough = false,
                30..=37 => self.fg = Color::Indexed((code - 30) as u8),
                39 => self.fg = Color::Default,
                40..=47 => self.bg = Color::Indexed((code - 40) as u8),
                49 => self.bg = Color::Default,
                90..=97 => self.fg = Color::Indexed((code - 90 + 8) as u8),
                100..=107 => self.bg = Color::Indexed((code - 100 + 8) as u8),
                38 | 48 => {
                    let (color, consumed) = extended_color(group, &params[i + 1..]);
                    i += consumed;
                    if let Some(color) = color {
                        if code == 38 {
                            self.fg = color;
                        } else {
                            self.bg = color;
                        }
                    }
                }
                _ => {}
            }
            i += 1;
        }
    }
}

/// Parses the color after 38/48. Returns the color and how many *following*
/// parameter groups it used (semicolon form uses following groups, colon
/// form keeps everything in one group).
fn extended_color(group: &[u16], rest: &[Vec<u16>]) -> (Option<Color>, usize) {
    let byte = |value: u16| value.min(255) as u8;
    if group.len() > 1 {
        // Colon form: 38:5:n, 38:2:r:g:b or 38:2:colorspace:r:g:b.
        let color = match group[1] {
            5 => group.get(2).map(|&n| Color::Indexed(byte(n))),
            2 => {
                let rgb = if group.len() >= 6 {
                    &group[3..6]
                } else {
                    &group[2..group.len().min(5)]
                };
                (rgb.len() == 3).then(|| Color::Rgb(byte(rgb[0]), byte(rgb[1]), byte(rgb[2])))
            }
            _ => None,
        };
        return (color, 0);
    }
    // Semicolon form: 38;5;n or 38;2;r;g;b.
    let value = |index: usize| rest.get(index).and_then(|g| g.first().copied());
    match value(0) {
        Some(5) => match value(1) {
            Some(n) => (Some(Color::Indexed(byte(n))), 2),
            None => (None, 1),
        },
        Some(2) => match (value(1), value(2), value(3)) {
            (Some(r), Some(g), Some(b)) => (Some(Color::Rgb(byte(r), byte(g), byte(b))), 4),
            _ => (None, rest.len().min(4)),
        },
        _ => (None, 0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sgr(text: &str) -> Vec<Vec<u16>> {
        text.split(';')
            .map(|group| group.split(':').map(|n| n.parse().unwrap_or(0)).collect())
            .collect()
    }

    fn apply(text: &str) -> Style {
        let mut style = Style::default();
        style.apply_sgr(&sgr(text));
        style
    }

    #[test]
    fn basic_colors() {
        assert_eq!(apply("31").fg, Color::Indexed(1));
        assert_eq!(apply("47").bg, Color::Indexed(7));
        assert_eq!(apply("92").fg, Color::Indexed(10));
        assert_eq!(apply("104").bg, Color::Indexed(12));
        assert_eq!(apply("31;39").fg, Color::Default);
        assert_eq!(apply("41;49").bg, Color::Default);
    }

    #[test]
    fn attributes_on_and_off() {
        let style = apply("1;2;3;4;5;7;8;9");
        assert!(style.bold && style.dim && style.italic && style.underline);
        assert!(style.blink && style.inverse && style.hidden && style.strikethrough);
        assert_eq!(
            apply("1;2;3;4;5;7;8;9;22;23;24;25;27;28;29"),
            Style::default()
        );
        assert!(!apply("4:0").underline);
        assert!(apply("4:3").underline);
        assert!(apply("21").underline);
    }

    #[test]
    fn reset_clears_everything() {
        assert_eq!(apply("1;31;44;0"), Style::default());
    }

    #[test]
    fn color_256_semicolon_and_colon() {
        assert_eq!(apply("38;5;208").fg, Color::Indexed(208));
        assert_eq!(apply("48;5;17").bg, Color::Indexed(17));
        assert_eq!(apply("38:5:208").fg, Color::Indexed(208));
    }

    #[test]
    fn truecolor_forms() {
        assert_eq!(apply("38;2;1;2;3").fg, Color::Rgb(1, 2, 3));
        assert_eq!(apply("48;2;10;20;30").bg, Color::Rgb(10, 20, 30));
        assert_eq!(apply("38:2:1:2:3").fg, Color::Rgb(1, 2, 3));
        assert_eq!(apply("38:2::1:2:3").fg, Color::Rgb(1, 2, 3));
        assert_eq!(apply("38:2:0:1:2:3").fg, Color::Rgb(1, 2, 3));
        assert_eq!(apply("38;2;999;0;0").fg, Color::Rgb(255, 0, 0));
    }

    #[test]
    fn parameters_after_extended_color_still_apply() {
        let style = apply("38;5;100;1;48;2;1;2;3;4");
        assert_eq!(style.fg, Color::Indexed(100));
        assert_eq!(style.bg, Color::Rgb(1, 2, 3));
        assert!(style.bold && style.underline);
    }

    #[test]
    fn truncated_extended_color_is_ignored() {
        assert_eq!(apply("38;5"), Style::default());
        assert_eq!(apply("38;2;1;2"), Style::default());
        assert_eq!(apply("38"), Style::default());
        assert_eq!(apply("38:2:1"), Style::default());
    }
}
