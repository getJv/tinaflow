use std::sync::mpsc::Sender;

use ksni::{menu::StandardItem, Icon, MenuItem, Tray, TrayMethods};
use tinaflow_core::DictationState;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    ConfigureHotkey,
    OpenHistory,
    Uninstall,
}

pub struct TinaflowTray {
    state: DictationState,
    actions: Sender<TrayAction>,
}

pub type TrayHandle = ksni::Handle<TinaflowTray>;

impl TinaflowTray {
    pub async fn spawn(
        state: DictationState,
        actions: Sender<TrayAction>,
    ) -> Result<TrayHandle, ksni::Error> {
        Self { state, actions }
            .assume_sni_available(true)
            .spawn()
            .await
    }
}

pub async fn update_state(handle: &TrayHandle, state: DictationState) -> Option<()> {
    handle.update(|tray| tray.state = state).await
}

impl Tray for TinaflowTray {
    fn id(&self) -> String {
        "tinaflow".into()
    }

    fn title(&self) -> String {
        "Tinaflow".into()
    }

    fn icon_pixmap(&self) -> Vec<Icon> {
        vec![dot_icon_pixmap(self.state)]
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        [
            ("Configure Hotkey", TrayAction::ConfigureHotkey),
            ("STT History", TrayAction::OpenHistory),
            ("Uninstall", TrayAction::Uninstall),
        ]
        .into_iter()
        .map(|(label, action)| {
            StandardItem {
                label: label.into(),
                activate: Box::new(move |tray: &mut Self, _| {
                    let _ = tray.actions.send(action);
                }),
                ..Default::default()
            }
            .into()
        })
        .collect()
    }
}

pub fn dot_icon_pixmap(state: DictationState) -> Icon {
    const SIZE: i32 = 32;
    const CENTER: f32 = SIZE as f32 / 2.0;
    const RADIUS: f32 = 12.0;
    let rgb = u32::from_str_radix(&state.dot_color()[1..], 16)
        .expect("dictation colors are hexadecimal")
        .to_be_bytes();
    let mut data = Vec::with_capacity((SIZE * SIZE * 4) as usize);
    for y in 0..SIZE {
        for x in 0..SIZE {
            let dx = x as f32 + 0.5 - CENTER;
            let dy = y as f32 + 0.5 - CENTER;
            let coverage = (RADIUS + 0.5 - dx.hypot(dy)).clamp(0.0, 1.0);
            let alpha = (255.0 * coverage).round() as u8;
            let pixel = if alpha == 0 {
                [0; 4]
            } else {
                [alpha, rgb[1], rgb[2], rgb[3]]
            };
            data.extend_from_slice(&pixel);
        }
    }
    Icon {
        width: SIZE,
        height: SIZE,
        data,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;

    #[test]
    fn dot_is_argb32_with_transparent_corners_and_a_smooth_edge() {
        let icon = dot_icon_pixmap(DictationState::Idle);
        assert_eq!((icon.width, icon.height), (32, 32));
        assert_eq!(icon.data.len(), 32 * 32 * 4);
        assert_eq!(&icon.data[..4], &[0, 0, 0, 0]);
        assert!(icon
            .data
            .as_chunks::<4>()
            .0
            .iter()
            .any(|pixel| (1..255).contains(&pixel[0])));
    }

    #[test]
    fn dot_uses_the_color_of_each_state() {
        for (state, rgb) in [
            (DictationState::Idle, [0x9a, 0xa0, 0xa6]),
            (DictationState::Recording, [0xea, 0x43, 0x35]),
            (DictationState::Transcribing, [0x42, 0x85, 0xf4]),
        ] {
            let icon = dot_icon_pixmap(state);
            let center = (16 * 32 + 16) * 4;
            assert_eq!(icon.data[center], 255);
            assert_eq!(&icon.data[center + 1..center + 4], &rgb);
        }
    }

    #[test]
    fn menu_contains_only_the_three_actions_and_dispatches_them() {
        let (actions, receiver) = mpsc::channel();
        let mut tray = TinaflowTray {
            state: DictationState::Idle,
            actions,
        };
        let menu = tray.menu();
        assert_eq!(menu.len(), 3);
        assert!(receiver.try_recv().is_err());
        for (item, (label, action)) in menu.into_iter().zip([
            ("Configure Hotkey", TrayAction::ConfigureHotkey),
            ("STT History", TrayAction::OpenHistory),
            ("Uninstall", TrayAction::Uninstall),
        ]) {
            let MenuItem::Standard(item) = item else {
                panic!("expected a standard menu item");
            };
            assert_eq!(item.label, label);
            (item.activate)(&mut tray, None);
            assert_eq!(receiver.try_recv(), Ok(action));
        }
        drop(receiver);
        let MenuItem::Standard(item) = tray.menu().remove(0) else {
            panic!("expected a standard menu item");
        };
        (item.activate)(&mut tray, None);
    }
}
