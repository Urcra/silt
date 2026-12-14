//! The imperative shell: the terminal, the daemon's socket and its events.

use std::collections::BTreeSet;
use std::io::{Write, stdout};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use ratatui::DefaultTerminal;
use ratatui::crossterm::cursor::{MoveTo, RestorePosition, SavePosition};
use ratatui::crossterm::event::{self, DisableBracketedPaste, EnableBracketedPaste, Event};
use ratatui::crossterm::style::{Attribute, Color as CtColor, ResetColor, SetAttribute, SetBackgroundColor, SetForegroundColor};
use ratatui::crossterm::{execute, queue, terminal};
use ratatui::style::{Color, Modifier};
use silt_daemon::client::{self, Topics};
use silt_daemon::protocol::{BusEvent, BusSubscription, Response};

use crate::app::{App, Clock, Colors, Effect, Msg, Options};
use crate::config::{self, ColorsSetting};
use crate::view::{self, Hyperlink};

#[derive(Debug, thiserror::Error)]
pub enum TuiError {
    #[error("the terminal failed")]
    Terminal(#[from] std::io::Error),
}

/// Runs the TUI on the daemon at `socket` until the person quits, reading
/// its settings from `tui.toml` in `home`.
pub fn run(socket: &Path, home: &Path) -> Result<(), TuiError> {
    let config = match std::fs::read_to_string(home.join("tui.toml")) {
        Ok(text) => config::read(&text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => config::Config::default(),
        Err(error) => config::Config { problems: vec![format!("couldn't read tui.toml: {error}")], ..Default::default() },
    };
    let colors = match config.colors {
        ColorsSetting::Terminal => Colors::Terminal,
        ColorsSetting::Theme if truecolor() => Colors::Theme { dark: dark_terminal() },
        ColorsSetting::Theme => Colors::Terminal,
    };
    let (sender, inbox) = mpsc::channel();
    let listener = Listener::start(socket.to_owned(), sender.clone());
    let input = Input::start(sender.clone());
    spawn_clock(sender.clone());

    let mut terminal = ratatui::init();
    let _ = execute!(stdout(), EnableBracketedPaste);
    let size = terminal.size()?;
    let (mut app, effects) = App::new(Options {
        keymap: config.keymap,
        colors,
        clock: clock(),
        width: size.width,
        height: size.height,
        problems: config.problems,
        ssh: std::env::var_os("SSH_CONNECTION").is_some(),
    });
    let mut shell = Shell { socket, sender: &sender, listener: &listener, input: &input };
    let result = (|| {
        let mut quit = shell.perform(effects, &mut terminal)?;
        while !quit {
            let mut links = Vec::new();
            terminal.draw(|frame| links = view::draw_with_links(&app, frame))?;
            if !links.is_empty() {
                write_links(&mut stdout(), &links)?;
            }
            for msg in wait(&inbox) {
                quit |= shell.perform(app.update(msg), &mut terminal)?;
            }
        }
        Ok(())
    })();
    let _ = execute!(stdout(), DisableBracketedPaste);
    ratatui::restore();
    result
}

/// The next message, and any that came with it, so a burst draws once.
fn wait(inbox: &Receiver<Msg>) -> Vec<Msg> {
    let Ok(first) = inbox.recv() else { return vec![Msg::Unheard("the TUI's threads stopped".to_owned())] };
    std::iter::once(first).chain(inbox.try_iter()).collect()
}

struct Shell<'a> {
    socket: &'a Path,
    sender: &'a Sender<Msg>,
    listener: &'a Listener,
    input: &'a Input,
}

impl Shell<'_> {
    /// Runs the effects; true once one quits.
    fn perform(&mut self, effects: Vec<Effect>, terminal: &mut DefaultTerminal) -> Result<bool, TuiError> {
        let mut quit = false;
        for effect in effects {
            match effect {
                Effect::Quit => quit = true,
                Effect::Listen(change) => self.listener.change(change),
                Effect::Ask(ask) => {
                    let socket = self.socket.to_owned();
                    let sender = self.sender.clone();
                    thread::spawn(move || {
                        let answer = match client::send(&socket, &ask.request(), None) {
                            Ok(Response::Ok { data }) => ask.reply(data).map_err(|error| error.to_string()),
                            Ok(Response::Error { message }) => Err(message),
                            Err(error) => Err(error.to_string()),
                        };
                        let _ = sender.send(Msg::Answer(ask, answer));
                    });
                }
                Effect::Edit(text) => {
                    let edited = self.edit(&text, terminal)?;
                    let _ = self.sender.send(Msg::Edited(edited));
                }
                Effect::OpenBrowser { title, url } => {
                    let sender = self.sender.clone();
                    thread::spawn(move || {
                        if open_in_browser(&url).is_err() {
                            let _ = sender.send(Msg::BrowserFailed { title, url });
                        }
                    });
                }
            }
        }
        Ok(quit)
    }

    /// Hands the terminal to `$VISUAL` or `$EDITOR` to edit `text`.
    fn edit(&self, text: &str, terminal: &mut DefaultTerminal) -> Result<Result<String, String>, TuiError> {
        self.input.pause();
        let _ = execute!(stdout(), DisableBracketedPaste);
        ratatui::restore();
        let edited = run_editor(text);
        terminal::enable_raw_mode()?;
        execute!(stdout(), terminal::EnterAlternateScreen, EnableBracketedPaste)?;
        // A new terminal has no buffer to diff with, so it draws every cell again.
        *terminal = ratatui::Terminal::new(ratatui::backend::CrosstermBackend::new(stdout()))?;
        self.input.resume();
        let size = terminal.size()?;
        let _ = self.sender.send(Msg::Resize { width: size.width, height: size.height });
        Ok(edited)
    }
}

fn run_editor(text: &str) -> Result<String, String> {
    let editor = ["VISUAL", "EDITOR"]
        .into_iter()
        .find_map(|name| std::env::var(name).ok().filter(|value| !value.trim().is_empty()))
        .unwrap_or_else(|| if cfg!(windows) { "notepad".to_owned() } else { "vi".to_owned() });
    let mut words = editor.split_whitespace();
    let program = words.next().unwrap_or("vi");
    let path = std::env::temp_dir().join(format!("silt-prompt-{}.md", std::process::id()));
    std::fs::write(&path, text).map_err(|error| format!("couldn't write {}: {error}", path.display()))?;
    let status = std::process::Command::new(program).args(words).arg(&path).status();
    let edited = std::fs::read_to_string(&path);
    let _ = std::fs::remove_file(&path);
    match status {
        Ok(status) if status.success() => edited.map_err(|error| error.to_string()),
        Ok(status) => Err(format!("{program} exited with {status}")),
        Err(error) => Err(format!("couldn't run {program}: {error}")),
    }
}

/// The terminal's input, read on a thread of its own that stops reading while
/// an editor has the terminal.
struct Input {
    shared: Arc<(Mutex<Reading>, Condvar)>,
}

#[derive(Default)]
struct Reading {
    paused: bool,
    /// The thread saw the pause and stopped reading.
    stopped: bool,
}

impl Input {
    fn start(sender: Sender<Msg>) -> Self {
        let shared = Arc::new((Mutex::new(Reading::default()), Condvar::new()));
        let reading = Arc::clone(&shared);
        thread::spawn(move || {
            let (lock, changed) = &*reading;
            loop {
                {
                    let mut state = lock.lock().unwrap_or_else(PoisonError::into_inner);
                    if state.paused {
                        state.stopped = true;
                        changed.notify_all();
                        while state.paused {
                            state = changed.wait(state).unwrap_or_else(PoisonError::into_inner);
                        }
                        state.stopped = false;
                    }
                }
                match event::poll(Duration::from_millis(100)) {
                    Ok(false) => continue,
                    Ok(true) => {}
                    Err(_) => return,
                }
                let msg = match event::read() {
                    Ok(Event::Key(key)) => Msg::Key(key),
                    Ok(Event::Resize(width, height)) => Msg::Resize { width, height },
                    Ok(Event::Paste(text)) => Msg::Paste(text),
                    Ok(_) => continue,
                    Err(_) => return,
                };
                if sender.send(msg).is_err() {
                    return;
                }
            }
        });
        Self { shared }
    }

    /// Stops reading, waiting until the thread has.
    fn pause(&self) {
        let (lock, changed) = &*self.shared;
        let mut state = lock.lock().unwrap_or_else(PoisonError::into_inner);
        state.paused = true;
        while !state.stopped {
            state = changed.wait(state).unwrap_or_else(PoisonError::into_inner);
        }
    }

    fn resume(&self) {
        let (lock, changed) = &*self.shared;
        lock.lock().unwrap_or_else(PoisonError::into_inner).paused = false;
        changed.notify_all();
    }
}

fn spawn_clock(sender: Sender<Msg>) {
    thread::spawn(move || {
        while sender.send(Msg::Clock(clock())).is_ok() {
            thread::sleep(Duration::from_secs(20));
        }
    });
}

fn clock() -> Clock {
    let now = jiff::ZonedDateTime::now();
    let today = now.start_of_day().map_or(now.timestamp(), |start| start.timestamp());
    Clock {
        now_ms: now.timestamp().as_millisecond(),
        today_ms: today.as_millisecond(),
        offset_ms: i64::from(now.offset().seconds()) * 1000,
    }
}

/// The daemon's events on a connection of their own, connected again when
/// the daemon restarts.
struct Listener {
    shared: Arc<Mutex<Listening>>,
}

#[derive(Default)]
struct Listening {
    topics: BTreeSet<String>,
    writer: Option<Topics>,
}

impl Listener {
    fn start(socket: PathBuf, sender: Sender<Msg>) -> Self {
        let shared = Arc::new(Mutex::new(Listening::default()));
        let listening = Arc::clone(&shared);
        thread::spawn(move || {
            let mut lost = false;
            loop {
                let connected = {
                    let mut listening = listening.lock().unwrap_or_else(PoisonError::into_inner);
                    let topics = listening.topics.iter().cloned().collect();
                    client::events(&socket, topics).map(|(events, writer)| {
                        listening.writer = Some(writer);
                        events
                    })
                };
                match connected {
                    Ok(mut events) => {
                        if std::mem::take(&mut lost) && sender.send(Msg::Bus(BusEvent::Lagged)).is_err() {
                            return;
                        }
                        while let Ok(Some(event)) = events.recv() {
                            if sender.send(Msg::Bus(event)).is_err() {
                                return;
                            }
                        }
                    }
                    Err(error) if !lost => {
                        if sender.send(Msg::Unheard(error.to_string())).is_err() {
                            return;
                        }
                    }
                    Err(_) => {}
                }
                lost = true;
                listening.lock().unwrap_or_else(PoisonError::into_inner).writer = None;
                thread::sleep(Duration::from_secs(1));
            }
        });
        Self { shared }
    }

    fn change(&self, change: BusSubscription) {
        let mut listening = self.shared.lock().unwrap_or_else(PoisonError::into_inner);
        for topic in &change.unsubscribe {
            listening.topics.remove(topic);
        }
        listening.topics.extend(change.subscribe.iter().cloned());
        // A failed write loses the connection, whose next one subscribes afresh.
        if let Some(writer) = &mut listening.writer
            && writer.change(&change).is_err()
        {
            listening.writer = None;
        }
    }
}

fn truecolor() -> bool {
    std::env::var("COLORTERM").is_ok_and(|value| matches!(value.as_str(), "truecolor" | "24bit"))
}

/// Whether the terminal's background is dark, as `COLORFGBG` says when set.
fn dark_terminal() -> bool {
    let Ok(colors) = std::env::var("COLORFGBG") else { return true };
    let background = colors.rsplit(';').next().and_then(|bg| bg.parse::<u8>().ok());
    !matches!(background, Some(7 | 15))
}

/// Overwrites visible link cells with OSC 8 hyperlinks after ratatui draws.
fn write_links(out: &mut impl Write, links: &[Hyperlink]) -> std::io::Result<()> {
    queue!(out, SavePosition)?;
    for link in links {
        queue!(out, MoveTo(link.x, link.y), ResetColor)?;
        if let Some(fg) = link.style.fg.and_then(ct_color) {
            queue!(out, SetForegroundColor(fg))?;
        }
        if let Some(bg) = link.style.bg.and_then(ct_color) {
            queue!(out, SetBackgroundColor(bg))?;
        }
        if link.style.add_modifier.contains(Modifier::BOLD) {
            queue!(out, SetAttribute(Attribute::Bold))?;
        }
        if link.style.add_modifier.contains(Modifier::UNDERLINED) {
            queue!(out, SetAttribute(Attribute::Underlined))?;
        }
        out.write_all(view::format_osc8(&link.url, &link.text).as_bytes())?;
        queue!(out, ResetColor)?;
    }
    queue!(out, RestorePosition)?;
    out.flush()
}

fn ct_color(color: Color) -> Option<CtColor> {
    Some(match color {
        Color::Reset => CtColor::Reset,
        Color::Black => CtColor::Black,
        Color::Red => CtColor::DarkRed,
        Color::Green => CtColor::DarkGreen,
        Color::Yellow => CtColor::DarkYellow,
        Color::Blue => CtColor::DarkBlue,
        Color::Magenta => CtColor::DarkMagenta,
        Color::Cyan => CtColor::DarkCyan,
        Color::Gray => CtColor::Grey,
        Color::DarkGray => CtColor::DarkGrey,
        Color::LightRed => CtColor::Red,
        Color::LightGreen => CtColor::Green,
        Color::LightYellow => CtColor::Yellow,
        Color::LightBlue => CtColor::Blue,
        Color::LightMagenta => CtColor::Magenta,
        Color::LightCyan => CtColor::Cyan,
        Color::White => CtColor::White,
        Color::Rgb(r, g, b) => CtColor::Rgb { r, g, b },
        Color::Indexed(n) => CtColor::AnsiValue(n),
    })
}

fn open_in_browser(url: &str) -> Result<(), String> {
    if cfg!(all(unix, not(target_os = "macos")))
        && std::env::var_os("DISPLAY").is_none()
        && std::env::var_os("WAYLAND_DISPLAY").is_none()
        && std::env::var_os("WSL_DISTRO_NAME").is_none()
    {
        return Err("no display".to_owned());
    }
    let mut command = if cfg!(target_os = "windows") {
        let mut command = std::process::Command::new("rundll32");
        command.args(["url.dll,FileProtocolHandler", url]);
        command
    } else if cfg!(target_os = "macos") {
        let mut command = std::process::Command::new("open");
        command.arg(url);
        command
    } else {
        let opener = if std::env::var_os("WSL_DISTRO_NAME").is_some() { "wslview" } else { "xdg-open" };
        let mut command = std::process::Command::new(opener);
        command.arg(url);
        command
    };
    command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|error| error.to_string())
}
