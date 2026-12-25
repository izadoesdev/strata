//! A row is measured in terminal cells, before adding colour. Never let a file name
//! move the cursor, change the title or start another row.
use crate::{advice::Verdict, kind::Kind, text::place};
use std::{
    borrow::Cow,
    env,
    fmt::Write as _,
    io::{self, IsTerminal, Write},
    path::Path,
};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

#[derive(Clone, Copy)]
pub(super) enum Ink {
    Plain,
    Bold,
    Quiet,
    Accent,
    Good,
    Caution,
    Danger,
    Kind(Kind),
}

impl From<Verdict> for Ink {
    fn from(verdict: Verdict) -> Self {
        match verdict {
            Verdict::Safe => Ink::Good,
            Verdict::Check => Ink::Caution,
            Verdict::OnlyCopy => Ink::Danger,
            Verdict::Unknown => Ink::Bold,
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Colors {
    None,
    Basic,
    Indexed,
    True,
}

pub(super) fn dumb() -> bool {
    env::var("TERM").is_ok_and(|term| term == "dumb")
}

impl Colors {
    fn detect() -> Self {
        if dumb() || env::var_os("NO_COLOR").is_some() {
            Self::None
        } else if matches!(env::var("COLORTERM").as_deref(), Ok("truecolor" | "24bit")) {
            Self::True
        } else if env::var("TERM").is_ok_and(|term| term.contains("256color")) {
            Self::Indexed
        } else {
            Self::Basic
        }
    }

    fn paint(self, out: &mut String, ink: Ink, value: &str) {
        if self == Self::None || matches!(ink, Ink::Plain) || value.is_empty() {
            out.push_str(value);
            return;
        }
        // Text uses the terminal's own palette, which follows its background.
        let style = match ink {
            Ink::Plain => unreachable!(),
            Ink::Bold => "1",
            Ink::Quiet => "2",
            Ink::Accent => "1;36",
            Ink::Good => "1;32",
            Ink::Caution => "1;33",
            Ink::Danger => "1;31",
            Ink::Kind(kind) => {
                let color = kind.color();
                let [_, r, g, b] = color.to_be_bytes();
                match self {
                    Self::True => write!(out, "\x1b[38;2;{r};{g};{b}m").unwrap(),
                    Self::Indexed => {
                        let cube = |v: u8| (v as usize).saturating_sub(35) / 40;
                        let index = 16 + 36 * cube(r) + 6 * cube(g) + cube(b);
                        write!(out, "\x1b[38;5;{index}m").unwrap();
                    }
                    _ => {
                        let palette = [33, 34, 31, 36, 35, 35, 32, 36, 34, 31, 33, 34, 32, 37];
                        write!(out, "\x1b[{}m", palette[kind as usize]).unwrap();
                    }
                }
                out.push_str(value);
                out.push_str("\x1b[0m");
                return;
            }
        };
        write!(out, "\x1b[{style}m{value}\x1b[0m").unwrap();
    }
}

fn printable(value: &str) -> Cow<'_, str> {
    let control =
        |c: char| c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
    if value.contains(control) {
        Cow::Owned(value.replace(control, "�"))
    } else {
        Cow::Borrowed(value)
    }
}

/// Keep the name and enough of the start to tell two similar paths apart.
fn fit(value: &str, width: usize) -> Cow<'_, str> {
    if value.width() <= width {
        return Cow::Borrowed(value);
    }
    if width == 0 {
        return Cow::Borrowed("");
    }
    let mut room = width - 1;
    let mut end = value.len();
    for (offset, part) in value.grapheme_indices(true).rev() {
        if part.width() + width / 3 > room {
            break;
        }
        room -= part.width();
        end = offset;
    }
    let mut start = 0;
    for part in value[..end].graphemes(true) {
        if part.width() > room {
            break;
        }
        room -= part.width();
        start += part.len();
    }
    Cow::Owned(format!("{}…{}", &value[..start], &value[end..]))
}

pub(super) struct Page {
    pub width: usize,
    pub pipe: bool,
    colors: Colors,
    pub lines: Vec<String>,
}

impl Page {
    pub fn new(terminal: bool) -> Self {
        let width = if terminal {
            match crossterm::terminal::size() {
                Ok((width, _)) if width > 0 => width as usize,
                _ => 80,
            }
        } else {
            100
        };
        Self {
            width,
            pipe: !terminal,
            colors: if terminal {
                Colors::detect()
            } else {
                Colors::None
            },
            lines: vec![],
        }
    }

    pub fn blank(&self) -> Self {
        Self {
            lines: vec![],
            ..*self
        }
    }

    pub fn stdout() -> Self {
        Self::new(io::stdout().is_terminal())
    }

    pub fn path(&self, path: &Path) -> String {
        if self.pipe {
            path.to_string_lossy().into_owned()
        } else {
            place(path)
        }
    }

    pub fn row(&mut self) -> Row<'_> {
        Row {
            out: self.lines.push_mut(String::new()),
            colors: self.colors,
            left: if self.pipe { usize::MAX } else { self.width },
        }
    }

    pub fn title(&mut self, title: &str) -> Row<'_> {
        let mut row = self.row();
        row.add(Ink::Bold, title);
        row
    }

    /// Give prose as many lines as it needs, including on a narrow terminal.
    pub fn note(&mut self, label: &str, message: &str, ink: Ink) {
        let room = self.width.saturating_sub(label.width()).max(1);
        let message = printable(message);
        let mut rest = message.as_ref();
        let mut first = true;
        while !rest.is_empty() {
            let mut end = rest.len();
            if !self.pipe && rest.width() > room {
                let mut used = 0;
                for (offset, part) in rest.grapheme_indices(true) {
                    used += part.width();
                    if used > room && offset > 0 {
                        end = rest[..offset]
                            .rfind(' ')
                            .filter(|&i| i > 0)
                            .unwrap_or(offset);
                        break;
                    }
                }
            }
            let prefix = if first {
                label.to_owned()
            } else {
                " ".repeat(label.width())
            };
            self.row().add(Ink::Quiet, prefix).add(ink, &rest[..end]);
            first = false;
            rest = rest[end..].trim_start();
        }
    }

    pub fn write(self, out: &mut dyn Write) -> io::Result<()> {
        for line in self.lines {
            writeln!(out, "{}", line.trim_end())?;
        }
        Ok(())
    }
}

pub(super) struct Row<'a> {
    out: &'a mut String,
    colors: Colors,
    left: usize,
}

impl Row<'_> {
    pub fn add(&mut self, ink: Ink, value: impl AsRef<str>) -> &mut Self {
        let value = printable(value.as_ref());
        let value = fit(&value, self.left);
        self.left = self.left.saturating_sub(value.width());
        self.colors.paint(self.out, ink, &value);
        self
    }

    pub fn text(&mut self, value: impl AsRef<str>) -> &mut Self {
        self.add(Ink::Plain, value)
    }

    pub fn cell(&mut self, ink: Ink, value: &str, width: usize) -> &mut Self {
        let value = printable(value);
        let value = fit(&value, width);
        self.add(ink, &value)
            .text(" ".repeat(width.saturating_sub(value.width())))
    }
}

#[cfg(test)]
impl Page {
    pub fn plain(width: usize) -> Self {
        Self {
            width,
            pipe: false,
            colors: Colors::None,
            lines: vec![],
        }
    }
}

#[test]
fn preserves_the_end_of_wide_names_without_splitting_a_grapheme() {
    let path = format!("/Users/開発/{}/e\u{301}cole.cache", "世界".repeat(100));
    for width in 60..=200 {
        let mut page = Page::plain(width);
        page.title("Folder  ").text(&path);
        let line = &page.lines[0];
        assert!(line.width() <= width && line.ends_with("e\u{301}cole.cache"));
        assert!(line.contains("/Users/開発") && line.contains('…'));
    }
}
