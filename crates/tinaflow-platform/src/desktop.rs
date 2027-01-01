use std::env;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesktopEnvironment {
    Cosmic,
    Gnome,
    Sway,
    Kde,
    Hyprland,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionType {
    X11,
    Wayland,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlatformEnv {
    pub desktop: DesktopEnvironment,
    pub session: SessionType,
}

impl PlatformEnv {
    pub fn detect() -> Self {
        Self::from_env(|name| env::var_os(name).map(|value| value.to_string_lossy().into_owned()))
    }

    pub fn from_env<S: AsRef<str>>(mut get: impl FnMut(&str) -> Option<S>) -> Self {
        let mut read = |name| {
            get(name)
                .map(|value| value.as_ref().trim().to_ascii_lowercase())
                .filter(|value| !value.is_empty())
        };
        let desktop = if read("SWAYSOCK").is_some() {
            DesktopEnvironment::Sway
        } else if read("HYPRLAND_INSTANCE_SIGNATURE").is_some() {
            DesktopEnvironment::Hyprland
        } else {
            ["XDG_CURRENT_DESKTOP", "DESKTOP_SESSION"]
                .into_iter()
                .filter_map(&mut read)
                .find_map(|value| value.split(':').find_map(desktop_name))
                .unwrap_or(DesktopEnvironment::Other)
        };
        let session = match read("XDG_SESSION_TYPE").as_deref() {
            Some("wayland") => SessionType::Wayland,
            Some("x11") => SessionType::X11,
            _ if read("WAYLAND_DISPLAY").is_some() => SessionType::Wayland,
            _ if read("DISPLAY").is_some() => SessionType::X11,
            _ => SessionType::Unknown,
        };
        Self { desktop, session }
    }
}

fn desktop_name(name: &str) -> Option<DesktopEnvironment> {
    match name.trim() {
        "cosmic" => Some(DesktopEnvironment::Cosmic),
        "gnome" | "gnome-classic" | "gnome-xorg" | "gnome-wayland" => {
            Some(DesktopEnvironment::Gnome)
        }
        "sway" => Some(DesktopEnvironment::Sway),
        "kde" | "plasma" | "plasmax11" | "plasmawayland" => Some(DesktopEnvironment::Kde),
        "hyprland" => Some(DesktopEnvironment::Hyprland),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn detect(vars: &[(&str, &str)]) -> PlatformEnv {
        PlatformEnv::from_env(|name| vars.iter().find(|(key, _)| *key == name).map(|pair| pair.1))
    }

    #[test]
    fn recognizes_desktop_names_and_session_fallbacks() {
        use DesktopEnvironment::*;
        for (name, desktop) in [
            ("COSMIC", Cosmic),
            ("pop:GNOME", Gnome),
            ("sway", Sway),
            ("KDE", Kde),
            ("Hyprland", Hyprland),
            ("GNOME-derived", Other),
        ] {
            assert_eq!(detect(&[("XDG_CURRENT_DESKTOP", name)]).desktop, desktop);
        }
        assert_eq!(
            detect(&[
                ("XDG_CURRENT_DESKTOP", "unsupported"),
                ("DESKTOP_SESSION", "plasmawayland")
            ])
            .desktop,
            Kde
        );
        assert_eq!(
            detect(&[
                ("SWAYSOCK", "/run/sway.sock"),
                ("XDG_CURRENT_DESKTOP", "GNOME")
            ])
            .desktop,
            Sway
        );
        assert_eq!(
            detect(&[("HYPRLAND_INSTANCE_SIGNATURE", "present")]).desktop,
            Hyprland
        );
        assert_eq!(
            detect(&[("SWAYSOCK", ""), ("DESKTOP_SESSION", "GNOME")]).desktop,
            Gnome
        );
    }

    #[test]
    fn detects_explicit_sessions_before_display_fallbacks() {
        use SessionType::*;
        assert_eq!(
            detect(&[
                ("XDG_SESSION_TYPE", " X11 "),
                ("WAYLAND_DISPLAY", "wayland-0")
            ])
            .session,
            X11
        );
        assert_eq!(
            detect(&[("XDG_SESSION_TYPE", "Wayland"), ("DISPLAY", ":0")]).session,
            Wayland
        );
        assert_eq!(
            detect(&[
                ("XDG_SESSION_TYPE", "tty"),
                ("DISPLAY", ":0"),
                ("WAYLAND_DISPLAY", "wayland-0")
            ])
            .session,
            Wayland
        );
        assert_eq!(
            detect(&[("WAYLAND_DISPLAY", " "), ("DISPLAY", ":0")]).session,
            X11
        );
        assert_eq!(
            detect(&[("XDG_SESSION_TYPE", "tty")]),
            PlatformEnv {
                desktop: DesktopEnvironment::Other,
                session: Unknown
            }
        );
    }
}
