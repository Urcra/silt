//! The imperative shell: the terminal, the daemon's socket and its events.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use ratatui::crossterm::event::{self, Event};
use silt_daemon::client::{self, Topics};
use silt_daemon::protocol::{BusEvent, BusSubscription, Response};

use crate::app::{App, Clock, Colors, Effect, Msg, Options};
use crate::config::{self, ColorsSetting};
use crate::view;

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
        Err(_) => config::Config::default(),
    };
    let colors = match config.colors {
        ColorsSetting::Terminal => Colors::Terminal,
        ColorsSetting::Theme if truecolor() => Colors::Theme { dark: dark_terminal() },
        ColorsSetting::Theme => Colors::Terminal,
    };
    let (sender, inbox) = mpsc::channel();
    let listener = Listener::start(socket.to_owned(), sender.clone());
    spawn_input(sender.clone());
    spawn_clock(sender.clone());

    let mut terminal = ratatui::init();
    let size = terminal.size()?;
    let (mut app, effects) = App::new(Options {
        keymap: config.keymap,
        colors,
        clock: clock(),
        width: size.width,
        height: size.height,
        problems: config.problems,
    });
    let result = (|| {
        let mut quit = perform(effects, socket, &sender, &listener);
        while !quit {
            terminal.draw(|frame| view::draw(&app, frame))?;
            for msg in wait(&inbox) {
                quit |= perform(app.update(msg), socket, &sender, &listener);
            }
        }
        Ok(())
    })();
    ratatui::restore();
    result
}

/// The next message, and any that came with it, so a burst draws once.
fn wait(inbox: &Receiver<Msg>) -> Vec<Msg> {
    let Ok(first) = inbox.recv() else { return vec![Msg::Unheard("the TUI's threads stopped".to_owned())] };
    std::iter::once(first).chain(inbox.try_iter()).collect()
}

/// Runs the effects; true once one quits.
fn perform(effects: Vec<Effect>, socket: &Path, sender: &Sender<Msg>, listener: &Listener) -> bool {
    let mut quit = false;
    for effect in effects {
        match effect {
            Effect::Quit => quit = true,
            Effect::Listen(change) => listener.change(change),
            Effect::Ask(ask) => {
                let socket = socket.to_owned();
                let sender = sender.clone();
                thread::spawn(move || {
                    let answer = match client::send(&socket, &ask.request(), None) {
                        Ok(Response::Ok { data }) => ask.reply(data).map_err(|error| error.to_string()),
                        Ok(Response::Error { message }) => Err(message),
                        Err(error) => Err(error.to_string()),
                    };
                    let _ = sender.send(Msg::Answer(ask, answer));
                });
            }
        }
    }
    quit
}

fn spawn_input(sender: Sender<Msg>) {
    thread::spawn(move || {
        while let Ok(event) = event::read() {
            let msg = match event {
                Event::Key(key) => Msg::Key(key),
                Event::Resize(width, height) => Msg::Resize { width, height },
                _ => continue,
            };
            if sender.send(msg).is_err() {
                return;
            }
        }
    });
}

fn spawn_clock(sender: Sender<Msg>) {
    thread::spawn(move || {
        while sender.send(Msg::Clock(clock())).is_ok() {
            thread::sleep(Duration::from_secs(20));
        }
    });
}

fn clock() -> Clock {
    let now = jiff::Zoned::now();
    let today = now.start_of_day().map_or(now.timestamp(), |start| start.timestamp());
    Clock { now_ms: now.timestamp().as_millisecond(), today_ms: today.as_millisecond() }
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
