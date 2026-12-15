//! Which desktop session a Linux process was started in, from what its
//! environment says: the person's own desktop is driven through the
//! portal on Wayland and through XTest on X11 (ADR 0161, ADR 0165).

use std::ffi::OsString;

/// The person's desktop, as a process's environment names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Session {
    /// A Wayland session: its portal is asked, over the session's D-Bus.
    Wayland,
    /// An X11 session, on this display.
    X11(OsString),
    /// WSLg's X11 display inside a WSL distribution: it shows Linux
    /// programs' windows only, never Windows' own.
    Wslg(OsString),
    /// No desktop is named, as for a process started over SSH, from a
    /// console or by a service manager.
    None,
}

/// What of a process's environment says which session it's in.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionEnv {
    pub wayland_display: Option<OsString>,
    pub session_type: Option<String>,
    pub display: Option<OsString>,
    pub wsl: bool,
}

impl SessionEnv {
    pub fn of_process() -> Self {
        Self {
            wayland_display: std::env::var_os("WAYLAND_DISPLAY"),
            session_type: std::env::var("XDG_SESSION_TYPE").ok(),
            display: std::env::var_os("DISPLAY"),
            wsl: crate::wsl::on_wsl_kernel(),
        }
    }

    pub fn session(&self) -> Session {
        let set = |value: &Option<OsString>| value.clone().filter(|value| !value.is_empty());
        let display = set(&self.display);
        // WSLg's compositor has no portal, so its Wayland side can't be
        // driven; its XWayland shows what Linux programs open.
        if self.wsl {
            return display.map_or(Session::None, Session::Wslg);
        }
        let kind = self.session_type.as_deref();
        // XWayland sets `DISPLAY` in a Wayland session too, where XTest
        // reaches only X11 windows: the session's own word comes first.
        if kind == Some("wayland") || (set(&self.wayland_display).is_some() && kind != Some("x11")) {
            return Session::Wayland;
        }
        display.map_or(Session::None, Session::X11)
    }

    /// Why there's [`Session::None`], for the person to act on.
    pub fn why_none(&self) -> String {
        if self.wsl {
            return "Silt's daemon runs inside WSL with no DISPLAY, so it reaches no desktop. With WSLg it can drive Linux \
                    programs' windows: start the daemon from a WSL terminal that has DISPLAY set (`silt daemon restart`). \
                    Windows' own apps can't be driven from WSL; run Silt's Windows build for those."
                .to_owned();
        }
        let kind = self.session_type.as_deref().filter(|kind| !kind.is_empty());
        let started = kind.map_or_else(String::new, |kind| format!(" (its XDG_SESSION_TYPE is {kind})"));
        format!(
            "Silt's daemon was started outside your desktop session{started}: it has neither WAYLAND_DISPLAY nor DISPLAY, so \
             it can't reach this machine's desktop. Start it again from a terminal or launcher in your desktop session \
             (`silt daemon restart`)."
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(wayland: Option<&str>, kind: Option<&str>, display: Option<&str>) -> SessionEnv {
        SessionEnv {
            wayland_display: wayland.map(OsString::from),
            session_type: kind.map(str::to_owned),
            display: display.map(OsString::from),
            wsl: false,
        }
    }

    #[test]
    fn a_wayland_session_is_told_from_an_x11_one() {
        let x11 = |display: &str| Session::X11(display.into());
        assert_eq!(env(Some("wayland-0"), Some("wayland"), Some(":0")).session(), Session::Wayland, "Plasma and GNOME");
        assert_eq!(env(Some("wayland-0"), None, None).session(), Session::Wayland, "a compositor started by hand");
        assert_eq!(env(Some("wayland-0"), Some("x11"), Some(":0")).session(), x11(":0"), "a compositor nested in X11");
        assert_eq!(env(None, Some("x11"), Some(":0")).session(), x11(":0"));
        assert_eq!(env(None, None, Some(":1")).session(), x11(":1"));
    }

    /// XWayland's `DISPLAY` alone would drive only X11 windows, silently.
    #[test]
    fn a_wayland_session_without_its_display_variable_is_still_wayland() {
        assert_eq!(env(None, Some("wayland"), Some(":0")).session(), Session::Wayland);
        assert_eq!(env(Some(""), Some("wayland"), None).session(), Session::Wayland);
    }

    #[test]
    fn a_daemon_started_outside_the_session_reaches_no_desktop() {
        for stripped in [env(None, None, None), env(Some(""), Some("tty"), Some("")), env(None, Some("unspecified"), None)] {
            assert_eq!(stripped.session(), Session::None, "{stripped:?}");
        }
        let why = env(None, Some("tty"), None).why_none();
        assert!(why.contains("XDG_SESSION_TYPE is tty") && why.contains("silt daemon restart"), "{why}");
    }

    /// WSLg sets `WAYLAND_DISPLAY` too, but has no portal to ask.
    #[test]
    fn wsl_reaches_only_wslg_s_x11_display() {
        let wslg = SessionEnv { wsl: true, ..env(Some("wayland-0"), None, Some(":0")) };
        assert_eq!(wslg.session(), Session::Wslg(":0".into()));
        let bare = SessionEnv { wsl: true, ..env(Some("wayland-0"), None, None) };
        assert_eq!(bare.session(), Session::None);
        let why = bare.why_none();
        assert!(why.contains("WSL") && why.contains("Windows build"), "{why}");
    }
}
