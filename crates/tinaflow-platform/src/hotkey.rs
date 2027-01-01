use std::{iter::Peekable, process::Command, str::Chars};

use tinaflow_core::Config;

use crate::{check_status, DesktopEnvironment, PlatformEnv, PlatformError};

const MEDIA_KEYS_SCHEMA: &str = "org.gnome.settings-daemon.plugins.media-keys";
const CUSTOM_KEYBINDINGS: &str = "custom-keybindings";
const TINAFLOW_SLOT: &str =
    "/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/tinaflow/";
const TINAFLOW_SCHEMA: &str = concat!(
    "org.gnome.settings-daemon.plugins.media-keys.custom-keybinding:",
    "/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/tinaflow/"
);

pub fn manual_hotkey_hint(config: &Config) -> String {
    PlatformEnv::detect().desktop.manual_hotkey_hint(config)
}

impl DesktopEnvironment {
    pub fn manual_hotkey_hint(self, config: &Config) -> String {
        if self == Self::Sway {
            if let Ok((modifiers, key)) = parse_hotkey(&config.hotkey) {
                let combo = modifiers
                    .into_iter()
                    .map(|modifier| match modifier {
                        "Super" => "Mod4",
                        "Alt" => "Mod1",
                        other => other,
                    })
                    .chain(std::iter::once(key.as_str()))
                    .collect::<Vec<_>>()
                    .join("+");
                return format!(
                    "Add this line to your Sway config:\nbindsym {combo} exec tinaflow toggle"
                );
            }
        }
        format!(
            "In your desktop's keyboard settings, add a custom shortcut for '{}' that runs 'tinaflow toggle'.",
            config.hotkey
        )
    }
}

pub fn to_gnome_binding(hotkey: &str) -> Result<String, PlatformError> {
    let (modifiers, key) = parse_hotkey(hotkey)?;
    let mut binding = String::new();
    for modifier in modifiers {
        binding.push('<');
        binding.push_str(modifier);
        binding.push('>');
    }
    binding.push_str(&key);
    Ok(binding)
}

fn parse_hotkey(hotkey: &str) -> Result<(Vec<&'static str>, String), PlatformError> {
    let invalid = || PlatformError::InvalidHotkey(hotkey.into());
    let mut parts = hotkey.split('+').map(str::trim);
    let key = parts.next_back().ok_or_else(invalid)?;
    let mut modifiers = Vec::new();
    for part in parts {
        let modifier = match part.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => "Control",
            "alt" => "Alt",
            "shift" => "Shift",
            "super" | "meta" | "win" => "Super",
            _ => return Err(invalid()),
        };
        if modifiers.contains(&modifier) {
            return Err(invalid());
        }
        modifiers.push(modifier);
    }
    let key = match key.to_ascii_lowercase().as_str() {
        "enter" | "return" => "Return".into(),
        "esc" | "escape" => "Escape".into(),
        "tab" => "Tab".into(),
        "space" | "spacebar" => "space".into(),
        "backspace" => "BackSpace".into(),
        "del" | "delete" => "Delete".into(),
        "ins" | "insert" => "Insert".into(),
        "home" => "Home".into(),
        "end" => "End".into(),
        "pgup" | "pageup" | "page_up" => "Page_Up".into(),
        "pgdn" | "pagedown" | "page_down" => "Page_Down".into(),
        "up" => "Up".into(),
        "down" => "Down".into(),
        "left" => "Left".into(),
        "right" => "Right".into(),
        key if key.len() == 1 && key.as_bytes()[0].is_ascii_alphanumeric() => key.into(),
        key if key.strip_prefix('f').is_some_and(|number| {
            !number.starts_with('0') && number.parse::<u8>().is_ok_and(|n| (1..=35).contains(&n))
        }) =>
        {
            key.to_ascii_uppercase()
        }
        _ => return Err(invalid()),
    };
    Ok((modifiers, key))
}

pub fn register_gnome_hotkey(hotkey: &str, command: &str) -> Result<(), PlatformError> {
    register_with(hotkey, command, gsettings)
}

fn register_with(
    hotkey: &str,
    command: &str,
    mut run: impl FnMut(&[&str]) -> Result<String, PlatformError>,
) -> Result<(), PlatformError> {
    let binding = to_gnome_binding(hotkey)?;
    let mut slots = get_slots(&mut run)?;
    for (key, value) in [
        ("name", "Tinaflow"),
        ("command", command),
        ("binding", &binding),
    ] {
        run(&["set", TINAFLOW_SCHEMA, key, &quote_variant_string(value)])?;
    }
    if !slots.iter().any(|slot| slot == TINAFLOW_SLOT) {
        slots.push(TINAFLOW_SLOT.into());
        set_slots(&mut run, &slots)?;
    }
    Ok(())
}

pub fn unregister_gnome_hotkey() -> Result<(), PlatformError> {
    unregister_with(gsettings)
}

fn unregister_with(
    mut run: impl FnMut(&[&str]) -> Result<String, PlatformError>,
) -> Result<(), PlatformError> {
    let mut slots = get_slots(&mut run)?;
    let count = slots.len();
    slots.retain(|slot| slot != TINAFLOW_SLOT);
    if slots.len() != count {
        set_slots(&mut run, &slots)?;
    }
    Ok(())
}

fn get_slots(
    run: &mut impl FnMut(&[&str]) -> Result<String, PlatformError>,
) -> Result<Vec<String>, PlatformError> {
    parse_gsettings_list(&run(&["get", MEDIA_KEYS_SCHEMA, CUSTOM_KEYBINDINGS])?)
}

fn set_slots(
    run: &mut impl FnMut(&[&str]) -> Result<String, PlatformError>,
    slots: &[String],
) -> Result<(), PlatformError> {
    run(&[
        "set",
        MEDIA_KEYS_SCHEMA,
        CUSTOM_KEYBINDINGS,
        &format_gsettings_list(slots),
    ])?;
    Ok(())
}

fn gsettings(args: &[&str]) -> Result<String, PlatformError> {
    let program = "gsettings";
    let output = Command::new(program)
        .args(args)
        .output()
        .map_err(|source| PlatformError::CommandIo { program, source })?;
    check_status(program, output.status)?;
    String::from_utf8(output.stdout).map_err(|_| PlatformError::InvalidKeybindingList)
}

fn parse_gsettings_list(value: &str) -> Result<Vec<String>, PlatformError> {
    let value = value.trim();
    let value = value.strip_prefix("@as").unwrap_or(value).trim();
    let mut chars = value
        .strip_prefix('[')
        .and_then(|value| value.strip_suffix(']'))
        .ok_or(PlatformError::InvalidKeybindingList)?
        .chars()
        .peekable();
    let mut paths = Vec::new();
    skip_whitespace(&mut chars);
    if chars.peek().is_none() {
        return Ok(paths);
    }
    loop {
        paths.push(parse_variant_string(&mut chars).ok_or(PlatformError::InvalidKeybindingList)?);
        skip_whitespace(&mut chars);
        match chars.next() {
            None => return Ok(paths),
            Some(',') => skip_whitespace(&mut chars),
            _ => return Err(PlatformError::InvalidKeybindingList),
        }
    }
}

fn skip_whitespace(chars: &mut Peekable<Chars<'_>>) {
    while chars.next_if(|ch| ch.is_whitespace()).is_some() {}
}

fn parse_variant_string(chars: &mut Peekable<Chars<'_>>) -> Option<String> {
    let quote = chars.next().filter(|ch| matches!(ch, '\'' | '"'))?;
    let mut value = String::new();
    while let Some(ch) = chars.next() {
        if ch == quote {
            return Some(value);
        }
        value.push(if ch == '\\' {
            match chars.next()? {
                'n' => '\n',
                'r' => '\r',
                't' => '\t',
                escaped @ ('\'' | '"' | '\\') => escaped,
                _ => return None,
            }
        } else {
            ch
        });
    }
    None
}

fn format_gsettings_list(paths: &[String]) -> String {
    let values = paths
        .iter()
        .map(|path| quote_variant_string(path))
        .collect::<Vec<_>>();
    format!("[{}]", values.join(", "))
}

fn quote_variant_string(value: &str) -> String {
    let mut quoted = String::from("'");
    for ch in value.chars() {
        match ch {
            '\'' => quoted.push_str("\\'"),
            '\\' => quoted.push_str("\\\\"),
            '\n' => quoted.push_str("\\n"),
            '\r' => quoted.push_str("\\r"),
            '\t' => quoted.push_str("\\t"),
            _ => quoted.push(ch),
        }
    }
    quoted.push('\'');
    quoted
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hints_at_a_manual_shortcut_and_includes_a_sway_binding() {
        let config = Config {
            hotkey: "Win+Ctrl+Alt+Shift+F8".into(),
            ..Config::default()
        };
        assert_eq!(
            DesktopEnvironment::Sway.manual_hotkey_hint(&config),
            "Add this line to your Sway config:\nbindsym Mod4+Control+Mod1+Shift+F8 exec tinaflow toggle"
        );
        assert!(DesktopEnvironment::Cosmic
            .manual_hotkey_hint(&config)
            .contains(&config.hotkey));
        assert!(manual_hotkey_hint(&config).contains("tinaflow toggle"));
        let empty = Config {
            hotkey: String::new(),
            ..config
        };
        assert!(!DesktopEnvironment::Sway
            .manual_hotkey_hint(&empty)
            .contains("bindsym"));
    }

    #[test]
    fn converts_gnome_modifiers_and_keys() {
        for (input, binding) in [
            ("Super+Shift+D", "<Super><Shift>d"),
            ("Ctrl+Alt+Space", "<Control><Alt>space"),
            (" control + META + PageDown ", "<Control><Super>Page_Down"),
            ("Win+Enter", "<Super>Return"),
            ("f12", "F12"),
        ] {
            assert_eq!(to_gnome_binding(input).unwrap(), binding);
        }
        for hotkey in [
            "",
            "Super+",
            "+d",
            "Ctrl+Control+d",
            "Hyper+d",
            "Super+Shift",
            "Alt+F36",
            "Alt+F+1",
        ] {
            assert!(matches!(
                to_gnome_binding(hotkey),
                Err(PlatformError::InvalidHotkey(_))
            ));
        }
    }

    #[test]
    fn parses_and_formats_gsettings_arrays() {
        for empty in ["[]", "@as []", " @as [ ]\n"] {
            assert!(parse_gsettings_list(empty).unwrap().is_empty());
        }
        assert_eq!(format_gsettings_list(&[]), "[]");
        let paths = parse_gsettings_list("['/one/', \"/two/\"]\n").unwrap();
        assert_eq!(paths, ["/one/", "/two/"]);
        assert_eq!(format_gsettings_list(&paths), "['/one/', '/two/']");
        let escaped = vec!["with', a \\ backslash\n".into()];
        assert_eq!(
            parse_gsettings_list(&format_gsettings_list(&escaped)).unwrap(),
            escaped
        );
        for malformed in [
            "",
            "@ai []",
            "['missing end]",
            "['/one/' '/two/']",
            "['/one/',]",
            "[1]",
        ] {
            assert!(matches!(
                parse_gsettings_list(malformed),
                Err(PlatformError::InvalidKeybindingList)
            ));
        }
    }

    #[test]
    fn registers_once_and_preserves_other_keybindings() {
        let mut calls = Vec::new();
        register_with("Ctrl+D", "/some path/tinaflow toggle 'dictation'", |args| {
            calls.push(args.iter().map(|arg| arg.to_string()).collect::<Vec<_>>());
            Ok("['/other/']".into())
        })
        .unwrap();
        assert_eq!(calls[0], ["get", MEDIA_KEYS_SCHEMA, CUSTOM_KEYBINDINGS]);
        assert_eq!(calls[1], ["set", TINAFLOW_SCHEMA, "name", "'Tinaflow'"]);
        assert_eq!(
            calls[2],
            [
                "set",
                TINAFLOW_SCHEMA,
                "command",
                "'/some path/tinaflow toggle \\'dictation\\''"
            ]
        );
        assert_eq!(
            calls[3],
            ["set", TINAFLOW_SCHEMA, "binding", "'<Control>d'"]
        );
        assert_eq!(
            calls[4],
            [
                "set",
                MEDIA_KEYS_SCHEMA,
                CUSTOM_KEYBINDINGS,
                &format!("['/other/', '{TINAFLOW_SLOT}']")
            ]
        );
        register_with("Ctrl+D", "tinaflow toggle", |args| {
            assert!(args[0] == "get" || args[1] == TINAFLOW_SCHEMA);
            Ok(format!("['{TINAFLOW_SLOT}']"))
        })
        .unwrap();
    }

    #[test]
    fn unregisters_only_tinaflow_and_skips_an_empty_list() {
        let mut updates = Vec::new();
        unregister_with(|args| {
            if args[0] == "get" {
                Ok(format!("['{TINAFLOW_SLOT}', '/other/', '{TINAFLOW_SLOT}']"))
            } else {
                assert_eq!(&args[..3], ["set", MEDIA_KEYS_SCHEMA, CUSTOM_KEYBINDINGS]);
                updates.push(args[3].to_string());
                Ok(String::new())
            }
        })
        .unwrap();
        assert_eq!(updates, ["['/other/']"]);
        unregister_with(|args| {
            assert_eq!(args[0], "get");
            Ok("@as []".into())
        })
        .unwrap();
    }

    #[test]
    fn does_not_modify_keybindings_when_input_or_settings_are_invalid() {
        assert!(matches!(
            register_with("", "tinaflow toggle", |_| unreachable!()),
            Err(PlatformError::InvalidHotkey(_))
        ));
        assert!(matches!(
            unregister_with(|args| {
                assert_eq!(args[0], "get");
                Ok("unexpected format".into())
            }),
            Err(PlatformError::InvalidKeybindingList)
        ));
        assert!(matches!(
            register_with("Ctrl+D", "tinaflow toggle", |args| match args[0] {
                "get" => Ok("@as []".into()),
                _ if args[2] == "name" => Err(PlatformError::CommandIo {
                    program: "gsettings",
                    source: std::io::ErrorKind::NotFound.into()
                }),
                _ => unreachable!(),
            }),
            Err(PlatformError::CommandIo { .. })
        ));
    }
}
