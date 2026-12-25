//! A row is measured in terminal cells, before adding colour. Never let a file name
//! move the cursor, change the title or start another row.
use crate::{advice::Verdict, kind::Kind, report::Standing, text::place};
use crossterm::{
    cursor::{Hide, MoveTo},
    event::{self, EnableBracketedPaste, Event, KeyCode, KeyCode::*, KeyEventKind, KeyModifiers},
    execute, queue,
    terminal::{self, Clear, ClearType, EnterAlternateScreen},
};
use std::{
    borrow::Cow,
    env,
    fmt::Write as _,
    io::{self, IsTerminal, Write},
    panic,
    path::Path,
    sync::{
        Once, OnceLock,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    time::Duration,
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

impl From<Standing> for Ink {
    fn from(standing: Standing) -> Self {
        standing.verdict().map_or(Ink::Plain, Ink::from)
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

/// As much of some prose as there is room for. Whole sentences say more than the start of one.
pub(super) fn cut(text: &str, room: usize) -> Cow<'_, str> {
    if text.width() <= room {
        return Cow::Borrowed(text);
    }
    let sentences = text.match_indices(". ").map(|(end, _)| &text[..=end]);
    if let Some(whole) = sentences.take_while(|text| text.width() <= room).last() {
        return Cow::Borrowed(whole);
    }
    let start = &text[..line_end(text, room.saturating_sub(1))];
    Cow::Owned(format!("{}…", start.trim_end_matches([' ', ',', '.'])))
}

/// Where a line of prose ends that has this much room: between two words, if it can.
fn line_end(text: &str, room: usize) -> usize {
    let mut used = 0;
    for (offset, part) in text.grapheme_indices(true) {
        used += part.width();
        if used > room && offset > 0 {
            let space = text[..offset + part.len()].rfind(' ');
            return space.filter(|&space| space > 0).unwrap_or(offset);
        }
    }
    text.len()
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
            let end = if self.pipe {
                rest.len()
            } else {
                line_end(rest, room)
            };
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
        if self.left != usize::MAX {
            self.left = self.left.saturating_sub(value.width());
        }
        self.colors.paint(self.out, ink, &value);
        self
    }

    pub fn text(&mut self, value: impl AsRef<str>) -> &mut Self {
        self.add(Ink::Plain, value)
    }

    /// Prose loses its end when there is no room for all of it. A name would lose its middle.
    pub fn prose(&mut self, ink: Ink, text: &str) -> &mut Self {
        self.add(ink, cut(text, self.left))
    }

    pub fn cell(&mut self, ink: Ink, value: &str, width: usize) -> &mut Self {
        let value = printable(value);
        let value = if self.left == usize::MAX {
            value
        } else {
            fit(&value, width)
        };
        self.add(ink, &value)
            .text(" ".repeat(width.saturating_sub(value.width())))
    }
}

// Disable bracketed paste, show the cursor and leave the alternate screen.
// A signal handler can't ask crossterm or stdout to take a lock.
const LEAVE: &[u8] = b"\x1b[?2004l\x1b[?25h\x1b[?1049l";
static ORIGINAL: OnceLock<libc::termios> = OnceLock::new();
static SUSPEND: AtomicBool = AtomicBool::new(false);

/// Release builds abort on panic, so Drop alone cannot put the terminal back.
fn restore() {
    let mut out = io::stdout().lock();
    let _ = out.write_all(LEAVE);
    let _ = out.flush();
    let _ = terminal::disable_raw_mode();
}

fn enter() -> io::Result<()> {
    terminal::enable_raw_mode()?;
    execute!(
        io::stdout(),
        EnterAlternateScreen,
        Hide,
        EnableBracketedPaste
    )
}

extern "C" fn signal(number: i32) {
    if number == libc::SIGTSTP {
        SUSPEND.store(true, Relaxed);
        return;
    }
    // On hangup crossterm can read EOF forever. Restore here, then let
    // the shell see the original signal when the handler returns.
    // SAFETY: only async-signal-safe calls and immutable, preinitialised data.
    unsafe {
        libc::write(libc::STDOUT_FILENO, LEAVE.as_ptr().cast(), LEAVE.len());
        if let Some(mode) = ORIGINAL.get() {
            libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, mode);
        }
        libc::signal(number, libc::SIG_DFL);
        libc::raise(number);
    }
}

struct Screen {
    handlers: Vec<(i32, libc::sighandler_t)>,
}

impl Screen {
    fn open() -> io::Result<Self> {
        static HOOK: Once = Once::new();
        HOOK.call_once(|| {
            let previous = panic::take_hook();
            panic::set_hook(Box::new(move |info| {
                if terminal::is_raw_mode_enabled().unwrap_or(false) {
                    restore();
                }
                previous(info);
            }));
        });
        // Each command opens at most one screen, with stdin on the terminal.
        let mut mode = std::mem::MaybeUninit::uninit();
        // SAFETY: tcgetattr initialises the complete termios on success.
        unsafe {
            if libc::tcgetattr(libc::STDIN_FILENO, mode.as_mut_ptr()) != 0 {
                return Err(io::Error::last_os_error());
            }
            let _ = ORIGINAL.set(mode.assume_init());
        }
        let mut screen = Self { handlers: vec![] };
        for number in [libc::SIGTSTP, libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
            // SAFETY: the handler has the C signal ABI and uses no locks.
            let old = unsafe { libc::signal(number, signal as *const () as libc::sighandler_t) };
            if old == libc::SIG_ERR {
                return Err(io::Error::last_os_error());
            }
            screen.handlers.push((number, old));
        }
        enter()?;
        Ok(screen)
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        restore();
        for &(number, old) in &self.handlers {
            // SAFETY: restore the handler returned for this signal by signal().
            unsafe {
                libc::signal(number, old);
            }
        }
    }
}

/// A timeout lets background results reach the screen without a keystroke.
/// Leave the page blank when nothing has changed.
pub(super) fn interact(
    mut update: impl FnMut(Option<Event>, &mut Page, usize) -> io::Result<Option<bool>>,
) -> io::Result<bool> {
    let _screen = Screen::open()?;
    let mut input = Some(Event::Resize(0, 0));
    let mut previous = Vec::new();
    loop {
        let mut page = Page::new(true);
        let height = match terminal::size()?.1 {
            0 => 24,
            height => height as usize,
        };
        if let Some(accept) = update(input.take(), &mut page, height)? {
            return Ok(accept);
        }
        if !page.lines.is_empty() {
            let mut frame = vec![];
            for (y, line) in page.lines.iter().take(height).enumerate() {
                if previous.get(y) != Some(line) {
                    queue!(frame, MoveTo(0, y as u16), Clear(ClearType::CurrentLine))?;
                    frame.extend_from_slice(line.as_bytes());
                }
            }
            let mut out = io::stdout().lock();
            out.write_all(&frame)?;
            out.flush()?;
            previous = page.lines;
        }
        let mut suspend = SUSPEND.swap(false, Relaxed);
        if !suspend && event::poll(Duration::from_millis(50))? {
            match event::read()? {
                Event::Key(key) if key.kind == KeyEventKind::Release => {}
                Event::Key(key) if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    match key.code {
                        Char('z') => suspend = true,
                        Char('c' | 'd') => return Ok(false),
                        _ => {}
                    }
                }
                event => input = Some(event),
            }
        }
        if suspend {
            restore();
            // SAFETY: SIGSTOP suspends this process until the shell resumes it.
            unsafe {
                libc::raise(libc::SIGSTOP);
            }
            enter()?;
            input = Some(Event::Resize(0, 0));
        }
        if matches!(input, Some(Event::Resize(..))) {
            previous.clear();
        }
    }
}

pub(super) fn navigate(
    code: KeyCode,
    cursor: &mut usize,
    len: usize,
    step: usize,
    typing: bool,
) -> bool {
    let last = len.saturating_sub(1);
    *cursor = match code {
        Up => cursor.saturating_sub(1),
        Down => (*cursor + 1).min(last),
        Char('k') if !typing => cursor.saturating_sub(1),
        Char('j') if !typing => (*cursor + 1).min(last),
        PageUp => cursor.saturating_sub(step),
        PageDown => (*cursor + step).min(last),
        Home => 0,
        End => last,
        _ => return false,
    };
    true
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
