//! Each thread's virtual desktop (ADR 0161): an Xvfb, a session bus and an
//! accessibility bus in a sandbox of their own, which the daemon drives
//! through the X socket and the accessibility bus's socket the sandbox
//! shares out. The agent's sandbox never gets either; it reaches the
//! desktop only through the `computer` tools.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use silt_os::atspi::Accessibility;
use silt_os::x11::{Display, X11Error};
use silt_workspace::{A11Y_BUS, DESKTOP_BUSES, DesktopPaths, Network, Reach, SESSION_BUS, SandboxPlan};

/// The desktop's screen: inside every profile's recommended range, and what
/// the agnostic profile's screenshots come at without scaling.
pub const SIZE: (u16, u16) = (1280, 800);
/// The X server's sandbox plan, and that of what's launched on the desktop.
const SERVER_PLAN: &str = "server.json";
const LAUNCH_PLAN: &str = "launch.json";
/// How long a new X server or bus has to answer.
const READY: Duration = Duration::from_secs(15);
/// The accessibility bus's configuration, which at-spi2-core installs: the
/// first that exists, in the order its own launcher reads them.
const A11Y_CONFIGS: [&str; 2] = ["/etc/at-spi2/accessibility.conf", "/usr/share/defaults/at-spi2/accessibility.conf"];
/// What makes toolkits that ask before they publish a tree publish one:
/// GTK 2 and Firefox, Qt, and Chromium and Electron.
const A11Y_ON: [(&str, &str); 3] =
    [("GNOME_ACCESSIBILITY", "1"), ("QT_LINUX_ACCESSIBILITY_ALWAYS_ON", "1"), ("ACCESSIBILITY_ENABLED", "1")];

/// The package that has Xvfb, as each distribution family names it.
pub const XVFB_PACKAGES: &str = "the `xvfb` package on Debian and Ubuntu, `xorg-server-xvfb` on Arch, \
`xorg-x11-server-Xvfb` on Fedora";
/// The most bytes of a Unix socket's path that Linux takes.
const SOCKET_PATH_MOST: usize = 107;

/// One thing the virtual desktop needs here, for `silt access doctor`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Need {
    pub met: bool,
    /// Without it no desktop starts; the others only take a feature away.
    pub required: bool,
    pub said: String,
}

/// What the virtual desktop needs on this machine besides Silt's sandbox,
/// each found or what to install.
pub fn needs() -> Vec<Need> {
    let path = silt_os::program_path();
    let found = |program: &str| silt_os::find_program(program, &path);
    let need = |met: bool, required: bool, said: String| Need { met, required, said };
    let xvfb = found("Xvfb");
    let dbus = found("dbus-daemon");
    let a11y = A11Y_CONFIGS.into_iter().find(|config| Path::new(config).exists());
    vec![
        match &xvfb {
            Some(xvfb) => need(true, true, format!("Xvfb, the virtual desktop's X server: {}", xvfb.display())),
            None => need(false, true, DesktopError::NoXvfb.to_string()),
        },
        match (&dbus, a11y) {
            (Some(_), Some(_)) => need(true, false, "D-Bus and AT-SPI2, for the accessibility tree".into()),
            (None, _) => need(false, false, format!("{NO_DBUS}: agents get screenshots only, no accessibility tree")),
            (_, None) => need(false, false, format!("{NO_AT_SPI}: agents get screenshots only")),
        },
    ]
}

const NO_DBUS: &str = "dbus-daemon isn't installed (the `dbus` package on Debian, Ubuntu and Arch, `dbus-daemon` on Fedora)";
const NO_AT_SPI: &str = "at-spi2-core isn't installed, so programs publish no accessibility tree (the `at-spi2-core` package \
on Debian, Ubuntu, Arch and Fedora)";

/// What Xvfb last said that tells why it failed: its keymap compiler's
/// warnings, which every start prints, left out.
fn last_said(log: &str) -> String {
    let noise = |line: &str| {
        let line = line.trim();
        line.is_empty()
            || line.starts_with('>')
            || line.contains("xkbcomp")
            || line.contains("XKEYBOARD keymap compiler")
            || line.contains("Could not resolve keysym")
    };
    let told: Vec<&str> = log.lines().filter(|line| !noise(line)).collect();
    let last = told[told.len().saturating_sub(6)..].join("; ");
    if last.is_empty() { "it said nothing".to_owned() } else { last }
}

#[derive(Debug, thiserror::Error)]
pub enum DesktopError {
    #[error("{0:?} isn't a thread id a desktop can be kept under")]
    BadThread(String),
    #[error("the virtual desktop needs Xvfb, which isn't installed on this machine. Install {XVFB_PACKAGES}, then try again")]
    NoXvfb,
    #[error("the virtual desktop runs in Silt's sandbox, which can't be made on this machine: {0}")]
    NoSandbox(String),
    #[error(
        "the virtual desktop's socket would be at {path}, which at {length} bytes is longer than the {SOCKET_PATH_MOST} a \
         Unix socket's path may be; keep Silt's data in a shorter folder (SILT_HOME)"
    )]
    LongSocket { path: PathBuf, length: usize },
    #[error(
        "programs on the virtual desktop get the workspace's network, which this machine can't give them: {0}. Install it, \
         or give the workspace another network, as `silt workspace policy <workspace> --network none` does"
    )]
    NoNetwork(String),
    #[error("the desktop's files: {0}")]
    Io(#[from] std::io::Error),
    #[error("the virtual desktop's X server (Xvfb, as display :0 in its own sandbox) didn't start: {0}")]
    NotStarted(String),
    #[error(transparent)]
    X11(#[from] X11Error),
}

/// What a desktop needs to start.
pub struct DesktopStart<'a> {
    pub data_dir: &'a Path,
    pub thread: &'a str,
    pub checkout: &'a Path,
    pub reach: &'a Reach,
    /// The `silt` whose `sandbox-run` starts its programs.
    pub silt: &'a Path,
}

pub struct Desktop {
    dir: PathBuf,
    silt: PathBuf,
    home: Option<PathBuf>,
    /// The X server and the buses, each in the server's sandbox.
    servers: Vec<tokio::process::Child>,
    display: Arc<Mutex<Display>>,
    /// The accessibility bus, or why there's none.
    accessibility: Result<Arc<Accessibility>, String>,
    /// The buses' variables for what's launched on the desktop.
    buses: Vec<(&'static str, String)>,
    /// The network what's launched on the desktop gets.
    network: Network,
    /// What's launched and still running, ended with the desktop.
    launched: Mutex<Vec<tokio::process::Child>>,
}

/// How a program launched on the desktop fared in its first moments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Launched {
    Running(u32),
    /// It ended already, with what it printed last.
    Ended {
        status: std::process::ExitStatus,
        said: String,
    },
}

/// How long a launched program is watched for an early end, which a
/// mistyped command or a missing program comes to.
const LAUNCH_WATCH: Duration = Duration::from_millis(750);

/// Where a thread's desktop keeps its sandbox plan, home and socket.
pub fn desktop_dir(data_dir: &Path, thread: &str) -> Result<PathBuf, DesktopError> {
    let fits = !thread.is_empty()
        && thread.len() <= 64
        && thread.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_');
    if !fits {
        return Err(DesktopError::BadThread(thread.to_owned()));
    }
    Ok(data_dir.join("desktops").join(thread))
}

impl Desktop {
    /// Starts the thread's X server in its sandbox and connects once it
    /// answers.
    pub async fn start(start: DesktopStart<'_>) -> Result<Self, DesktopError> {
        let dir = desktop_dir(start.data_dir, start.thread)?;
        let xvfb = silt_os::find_program("Xvfb", &silt_os::program_path()).ok_or(DesktopError::NoXvfb)?;
        // Found before the X server is started in it, so that a machine
        // without a sandbox isn't told its X server failed.
        if let Some(why) = crate::sandbox::unavailable(silt_workspace::Backend::Bubblewrap) {
            return Err(DesktopError::NoSandbox(why.to_owned()));
        }
        let dbus = silt_os::find_program("dbus-daemon", &silt_os::program_path());
        let (sockets, desktop_home, buses) = (dir.join("x11"), dir.join("home"), dir.join("bus"));
        let socket = sockets.join("X0");
        let length = socket.as_os_str().len();
        if length > SOCKET_PATH_MOST {
            return Err(DesktopError::LongSocket { path: socket, length });
        }
        for folder in [&sockets, &desktop_home, &buses] {
            std::fs::create_dir_all(folder)?;
        }
        // Sockets left by an earlier desktop that wasn't stopped.
        for stale in [socket.clone(), buses.join(SESSION_BUS), buses.join(A11Y_BUS)] {
            let _ = std::fs::remove_file(stale);
        }
        let home = silt_os::home_dir();
        let paths = DesktopPaths {
            home: home.clone(),
            desktop_home,
            sockets,
            buses: buses.clone(),
            checkout: start.checkout.to_owned(),
            data_dir: Some(start.data_dir.to_owned()),
            read_only: [Some(xvfb.clone()), dbus.clone()].into_iter().flatten().collect(),
        };
        let plan = silt_workspace::desktop_plan(&paths, start.reach);
        // The X server itself needs no network, only what's launched on it.
        let server_plan = SandboxPlan { network: Network::None, ..plan.clone() };
        for (file, plan) in [(SERVER_PLAN, &server_plan), (LAUNCH_PLAN, &plan)] {
            std::fs::write(dir.join(file), serde_json::to_vec(plan).map_err(std::io::Error::other)?)?;
        }
        let log = std::fs::File::create(dir.join("xvfb.log"))?;
        let size = format!("{}x{}x24", SIZE.0, SIZE.1);
        let server_plan = dir.join(SERVER_PLAN);
        let mut server = sandboxed(start.silt, &server_plan, home.as_deref(), &[])
            .arg(&xvfb)
            // The X server's shared memory lives in the sandbox's own IPC
            // namespace, which the daemon and launched programs don't share.
            .args([":0", "-screen", "0", &size, "-nolisten", "tcp", "-extension", "MIT-SHM"])
            .stdout(Stdio::null())
            .stderr(log)
            .kill_on_drop(true)
            .spawn()?;
        let began = Instant::now();
        let log = dir.join("xvfb.log");
        let said = || last_said(&std::fs::read_to_string(&log).unwrap_or_default());
        while let Err(refused) = std::os::unix::net::UnixStream::connect(&socket) {
            if let Some(status) = server.try_wait()? {
                return Err(DesktopError::NotStarted(format!(
                    "it exited ({status}), saying: {}. Its log is {}",
                    said(),
                    log.display()
                )));
            }
            if began.elapsed() > READY {
                return Err(DesktopError::NotStarted(format!(
                    "it didn't answer on {} within {}s ({refused}), saying: {}. Its log is {}",
                    socket.display(),
                    READY.as_secs(),
                    said(),
                    log.display()
                )));
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let display = tokio::task::spawn_blocking(move || Display::connect(&socket))
            .await
            .map_err(|error| DesktopError::NotStarted(error.to_string()))??;
        let mut desktop = Self {
            dir,
            silt: start.silt.to_owned(),
            home,
            servers: vec![server],
            display: Arc::new(Mutex::new(display)),
            accessibility: Err(String::new()),
            buses: Vec::new(),
            network: start.reach.network,
            launched: Mutex::default(),
        };
        desktop.accessibility = match dbus {
            Some(dbus) => desktop.start_buses(&dbus, &server_plan, &buses).await,
            None => Err(NO_DBUS.to_owned()),
        };
        Ok(desktop)
    }

    /// Starts the session bus and the accessibility bus, which programs on
    /// the desktop publish their trees on, and connects to the latter.
    /// Without them the desktop still runs, with screenshots only.
    async fn start_buses(&mut self, dbus: &Path, plan: &Path, buses: &Path) -> Result<Arc<Accessibility>, String> {
        let address = |name: &str| format!("unix:path={DESKTOP_BUSES}/{name}");
        let session = [("DBUS_SESSION_BUS_ADDRESS", address(SESSION_BUS))];
        self.servers.push(self.bus(
            dbus,
            plan,
            &["--session".into(), format!("--address={}", address(SESSION_BUS))],
            &session,
        )?);
        self.buses.extend(session.iter().map(|(name, value)| (*name, value.clone())));
        let config = A11Y_CONFIGS.into_iter().find(|config| Path::new(config).exists()).ok_or(NO_AT_SPI)?;
        // The registry it starts finds its bus by these.
        let a11y = [("AT_SPI_BUS_ADDRESS", address(A11Y_BUS)), session[0].clone()];
        let args = [format!("--config-file={config}"), format!("--address={}", address(A11Y_BUS))];
        self.servers.push(self.bus(dbus, plan, &args, &a11y)?);
        self.buses.push(("AT_SPI_BUS_ADDRESS", address(A11Y_BUS)));
        let socket = buses.join(A11Y_BUS);
        let began = Instant::now();
        while std::os::unix::net::UnixStream::connect(&socket).is_err() {
            if began.elapsed() > READY {
                return Err(format!("the accessibility bus didn't answer within {}s", READY.as_secs()));
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let connected = tokio::task::spawn_blocking(move || Accessibility::connect(&socket)).await;
        connected.map_err(|error| error.to_string())?.map(Arc::new).map_err(|error| error.to_string())
    }

    fn bus(&self, dbus: &Path, plan: &Path, args: &[String], env: &[(&str, String)]) -> Result<tokio::process::Child, String> {
        let log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.dir.join("dbus.log"))
            .map_err(|error| error.to_string())?;
        sandboxed(&self.silt, plan, self.home.as_deref(), env)
            .arg(dbus)
            .arg("--nofork")
            .args(args)
            .stdout(Stdio::null())
            .stderr(log)
            .kill_on_drop(true)
            .spawn()
            .map_err(|error| format!("the desktop's D-Bus didn't start: {error}"))
    }

    /// The accessibility bus, or why the desktop has none.
    pub fn accessibility(&self) -> Result<&Accessibility, &str> {
        self.accessibility.as_deref().map_err(String::as_str)
    }

    /// The X display, for one call's actions at a time.
    pub fn display(&self) -> Arc<Mutex<Display>> {
        self.display.clone()
    }

    /// Starts `command` on the desktop, in its sandbox, with the checkout
    /// read-only; what it prints goes to the desktop's `launched.log`.
    pub async fn launch(&self, command: &str) -> Result<Launched, DesktopError> {
        // Found first: without it the program would end at once, unseen.
        silt_os::sandbox::tools(self.network).map_err(|error| DesktopError::NoNetwork(error.to_string()))?;
        let path = self.dir.join("launched.log");
        let log = std::fs::OpenOptions::new().create(true).append(true).open(&path)?;
        let before = log.metadata()?.len();
        let mut env = self.buses.clone();
        if self.accessibility.is_ok() {
            env.extend(A11Y_ON.iter().map(|(name, value)| (*name, (*value).to_owned())));
        }
        let mut child = sandboxed(&self.silt, &self.dir.join(LAUNCH_PLAN), self.home.as_deref(), &env)
            .args(["/bin/sh", "-c", command])
            .env("DISPLAY", ":0")
            .stdin(Stdio::null())
            .stdout(log.try_clone()?)
            .stderr(log)
            .kill_on_drop(true)
            .spawn()?;
        let id = child.id().unwrap_or_default();
        if let Ok(ended) = tokio::time::timeout(LAUNCH_WATCH, child.wait()).await {
            let printed = std::fs::read(&path).unwrap_or_default();
            let printed =
                String::from_utf8_lossy(printed.get(usize::try_from(before).unwrap_or(usize::MAX)..).unwrap_or_default())
                    .into_owned();
            return Ok(Launched::Ended { status: ended?, said: last_said(&printed) });
        }
        if let Ok(mut launched) = self.launched.lock() {
            launched.retain_mut(|child| matches!(child.try_wait(), Ok(None)));
            launched.push(child);
        }
        Ok(Launched::Running(id))
    }

    /// Stops what was launched, the X server and the buses.
    pub async fn stop(mut self) {
        let launched = self.launched.get_mut().map(std::mem::take).unwrap_or_default();
        for mut child in launched.into_iter().chain(std::mem::take(&mut self.servers)) {
            let _ = child.kill().await;
        }
    }
}

/// `silt sandbox-run` with the desktop's plan, given only what a desktop
/// needs of the daemon's variables, and `env`.
fn sandboxed(silt: &Path, plan: &Path, home: Option<&Path>, env: &[(&str, String)]) -> tokio::process::Command {
    let mut command = tokio::process::Command::new(silt);
    command.args(["sandbox-run", "--plan"]).arg(plan).arg("--").env_clear();
    for name in ["PATH", "LANG", "LC_ALL", "TZ"] {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    if let Some(home) = home {
        command.env("HOME", home);
    }
    command.envs(env.iter().map(|(name, value)| (name, value)));
    command
}

/// The X display and its accessibility bus, as the desktop
/// [`silt_computer::Session`] drives them.
pub struct X11Computer<'a> {
    display: &'a mut Display,
    accessibility: Result<&'a Accessibility, &'a str>,
}

impl<'a> X11Computer<'a> {
    pub const fn new(display: &'a mut Display, accessibility: Result<&'a Accessibility, &'a str>) -> Self {
        Self { display, accessibility }
    }

    /// The display, for what the person's desktop checks around each call.
    pub fn x11(&self) -> &Display {
        self.display
    }

    fn accessibility(&self) -> Result<&'a Accessibility, String> {
        self.accessibility.map_err(|why| format!("this desktop has no accessibility tree: {why}; use screenshots instead"))
    }

    fn click_at(&mut self, x: i32, y: i32) -> Result<(), X11Error> {
        let unit = |v: i32| i16::try_from(v.clamp(i16::MIN.into(), i16::MAX.into())).unwrap_or_default();
        self.display.move_pointer(unit(x), unit(y))?;
        self.display.button(silt_os::x11::Button::Left, true)?;
        self.display.button(silt_os::x11::Button::Left, false)?;
        self.display.sync()
    }
}

/// An accessibility node as the model reads it.
fn ax_node(node: silt_os::atspi::Node) -> silt_computer::AxNode {
    silt_computer::AxNode {
        handle: node.handle.to_string(),
        role: node.role,
        name: node.name,
        value: node.value,
        bounds: node.bounds.map(|b| silt_computer::OsRect {
            x: b.x.into(),
            y: b.y.into(),
            width: b.width.into(),
            height: b.height.into(),
        }),
        states: node.states.into_iter().map(str::to_owned).collect(),
        children: node.children.into_iter().map(ax_node).collect(),
    }
}

impl silt_computer::Computer for X11Computer<'_> {
    type Error = String;

    fn display(&self) -> silt_computer::Display {
        let (width, height) = self.display.size();
        silt_computer::Display {
            physical: silt_computer::Size { width: width.into(), height: height.into() },
            origin: silt_computer::OsPoint { x: 0.0, y: 0.0 },
            scale: 1.0,
        }
    }

    fn capture(&mut self) -> Result<silt_computer::Capture, String> {
        let shot = self.display.capture().map_err(|error| error.to_string())?;
        let rgba = shot.rgb.as_chunks::<3>().0.iter().flat_map(|[r, g, b]| [*r, *g, *b, u8::MAX]).collect();
        Ok(silt_computer::Capture { size: silt_computer::Size { width: shot.width.into(), height: shot.height.into() }, rgba })
    }

    fn inject(&mut self, input: &silt_computer::Input) -> Result<(), String> {
        use silt_computer::Input;
        use silt_os::x11::Button as X;
        let button = |button: silt_computer::Button| match button {
            silt_computer::Button::Left => X::Left,
            silt_computer::Button::Right => X::Right,
            silt_computer::Button::Middle => X::Middle,
            silt_computer::Button::Back => X::Back,
            silt_computer::Button::Forward => X::Forward,
        };
        let done = match input {
            Input::MoveTo(at) => self.display.move_pointer(os_unit(at.x), os_unit(at.y)),
            Input::Press(pressed) => self.display.button(button(*pressed), true),
            Input::Release(released) => self.display.button(button(*released), false),
            Input::Wheel { dx, dy } => {
                let notches = [(*dy, X::WheelDown, X::WheelUp), (*dx, X::WheelRight, X::WheelLeft)];
                notches.into_iter().try_for_each(|(by, forward, back)| {
                    let wheel = if by > 0 { forward } else { back };
                    (0..by.unsigned_abs()).try_for_each(|_| {
                        self.display.button(wheel, true)?;
                        self.display.button(wheel, false)
                    })
                })
            }
            Input::KeyDown(key) => self.display.key(keysym(*key), true),
            Input::KeyUp(key) => self.display.key(keysym(*key), false),
            Input::Text(text) => text.chars().try_for_each(|c| self.display.type_char(c)),
        };
        done.and_then(|()| self.display.sync()).map_err(|error| error.to_string())
    }

    fn cursor(&mut self) -> Result<silt_computer::OsPoint, String> {
        let (x, y) = self.display.pointer().map_err(|error| error.to_string())?;
        Ok(silt_computer::OsPoint { x: x.into(), y: y.into() })
    }

    fn ax_tree(&mut self) -> Result<silt_computer::AxNode, String> {
        let tree = self.accessibility()?.tree(silt_computer::ax::MAX_NODES + 1).map_err(|error| error.to_string())?;
        Ok(ax_node(tree))
    }

    fn ax_act(&mut self, handle: &str, verb: silt_computer::AxVerb, value: Option<&str>) -> Result<(), String> {
        use silt_computer::AxVerb;
        use silt_os::atspi::{Act, Acted};
        let handle = handle.parse().map_err(|error: silt_os::atspi::AtspiError| error.to_string())?;
        let act = match verb {
            AxVerb::Click => Act::Click,
            AxVerb::Focus => Act::Focus,
            AxVerb::SetValue => Act::SetValue(value.unwrap_or_default()),
            AxVerb::Select => Act::Select,
            AxVerb::Expand => Act::Expand,
            AxVerb::Collapse => Act::Collapse,
        };
        match self.accessibility()?.act(&handle, act).map_err(|error| error.to_string())? {
            Acted::Done => Ok(()),
            Acted::ClickAt(x, y) => self.click_at(x, y).map_err(|error| error.to_string()),
        }
    }

    fn windows(&mut self) -> Result<Vec<silt_computer::Window>, String> {
        let windows = self.display.windows().map_err(|error| error.to_string())?;
        Ok(windows
            .into_iter()
            .map(|window| silt_computer::Window {
                title: window.title,
                app: window.class,
                bounds: silt_computer::OsRect {
                    x: window.x.into(),
                    y: window.y.into(),
                    width: window.width.into(),
                    height: window.height.into(),
                },
                focused: false,
            })
            .collect())
    }

    fn sleep(&mut self, duration: Duration) {
        std::thread::sleep(duration);
    }
}

/// An OS coordinate as X11 takes it, held to its range.
fn os_unit(value: f64) -> i16 {
    #[expect(clippy::cast_possible_truncation, reason = "clamped to i16's range first")]
    let unit = value.round().clamp(f64::from(i16::MIN), f64::from(i16::MAX)) as i16;
    unit
}

/// The X keysym a key presses.
pub(crate) fn keysym(key: silt_computer::Key) -> u32 {
    use silt_computer::Key;
    match key {
        Key::Ctrl => 0xffe3,
        Key::Shift => silt_os::x11::SHIFT,
        Key::Alt => 0xffe9,
        Key::Super => 0xffeb,
        Key::Enter => 0xff0d,
        Key::Tab => 0xff09,
        Key::Escape => 0xff1b,
        Key::Backspace => 0xff08,
        Key::Delete => 0xffff,
        Key::Insert => 0xff63,
        Key::Space => 0x20,
        Key::Up => 0xff52,
        Key::Down => 0xff54,
        Key::Left => 0xff51,
        Key::Right => 0xff53,
        Key::Home => 0xff50,
        Key::End => 0xff57,
        Key::PageUp => 0xff55,
        Key::PageDown => 0xff56,
        Key::CapsLock => 0xffe5,
        Key::Menu => 0xff67,
        Key::PrintScreen => 0xff61,
        Key::F(n) => 0xffbe + u32::from(n.clamp(1, 35)) - 1,
        Key::Char(c) => silt_os::x11::char_keysym(c.to_ascii_lowercase()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_start_says_what_xvfb_said_not_its_keymap_warnings() {
        let log = "The XKEYBOARD keymap compiler (xkbcomp) reports:\n> Warning:          Could not resolve keysym XF86Sos\n\
                   Errors from xkbcomp are not fatal to the X server\n\n(EE)\nFatal server error:\n\
                   (EE) Server is already active for display 0\n";
        assert_eq!(last_said(log), "(EE); Fatal server error:; (EE) Server is already active for display 0");
        assert_eq!(last_said("> Warning: x\n"), "it said nothing");
        let long: String = (0..20).map(|line| format!("line {line}\n")).collect();
        assert_eq!(last_said(&long).split("; ").count(), 6, "only its last lines");
    }

    #[test]
    fn a_missing_xvfb_names_its_package_on_each_family() {
        let said = DesktopError::NoXvfb.to_string();
        for package in ["`xvfb`", "`xorg-server-xvfb`", "`xorg-x11-server-Xvfb`"] {
            assert!(said.contains(package), "{package} in {said}");
        }
        let no_sandbox = DesktopError::NoSandbox("bwrap: No permissions to create a new namespace".into()).to_string();
        assert!(no_sandbox.contains("sandbox") && !no_sandbox.contains("X server"), "{no_sandbox}");
    }

    #[test]
    fn keys_press_their_x_keysyms() {
        use silt_computer::Key;
        assert_eq!(keysym(Key::F(1)), 0xffbe);
        assert_eq!(keysym(Key::F(12)), 0xffc9);
        assert_eq!(keysym(Key::Char('A')), 0x61, "the key, with Shift a key of its own in the chord");
        assert_eq!(keysym(Key::Enter), 0xff0d);
    }

    #[test]
    fn a_desktop_is_kept_only_under_a_plain_thread_id() {
        let data = Path::new("/d");
        assert_eq!(desktop_dir(data, "0b7c-thread_1").expect("plain"), Path::new("/d/desktops/0b7c-thread_1"));
        for bad in ["", "..", "a/b", "a b", &"x".repeat(65)] {
            assert!(matches!(desktop_dir(data, bad), Err(DesktopError::BadThread(_))), "{bad:?}");
        }
    }
}
