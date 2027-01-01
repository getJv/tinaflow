#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum DictationState {
    #[default]
    Idle,
    Recording,
    Transcribing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DictationEvent {
    HotkeyPressed,
    EnterPressed,
    TranscriptionFinished,
    TranscriptionFailed,
}

impl DictationState {
    pub fn transition(self, event: DictationEvent, confirm_stop_with_enter: bool) -> Self {
        use DictationEvent::*;
        match (self, event) {
            (Self::Idle, HotkeyPressed) => Self::Recording,
            (Self::Recording, EnterPressed) => Self::Transcribing,
            (Self::Recording, HotkeyPressed) if !confirm_stop_with_enter => Self::Transcribing,
            (Self::Transcribing, TranscriptionFinished | TranscriptionFailed) => Self::Idle,
            _ => self,
        }
    }

    pub fn dot_color(self) -> &'static str {
        match self {
            Self::Idle => "#9aa0a6",
            Self::Recording => "#ea4335",
            Self::Transcribing => "#4285f4",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{DictationEvent::*, DictationState::*};

    #[test]
    fn starts_with_hotkey_and_stops_with_enter() {
        let state = Idle.transition(HotkeyPressed, true);
        assert_eq!(state, Recording);
        assert_eq!(state.transition(HotkeyPressed, true), Recording);
        let state = state.transition(EnterPressed, true);
        assert_eq!(state, Transcribing);
        assert_eq!(state.transition(TranscriptionFinished, true), Idle);
        assert_eq!(state.transition(TranscriptionFailed, true), Idle);
    }

    #[test]
    fn hotkey_can_stop_when_enter_confirmation_is_disabled() {
        assert_eq!(Recording.transition(HotkeyPressed, false), Transcribing);
    }

    #[test]
    fn ignores_events_outside_their_states() {
        assert_eq!(Idle.transition(EnterPressed, true), Idle);
        assert_eq!(Recording.transition(TranscriptionFailed, true), Recording);
        assert_eq!(Transcribing.transition(HotkeyPressed, true), Transcribing);
    }

    #[test]
    fn exposes_the_dot_colors() {
        assert_eq!(Idle.dot_color(), "#9aa0a6");
        assert_eq!(Recording.dot_color(), "#ea4335");
        assert_eq!(Transcribing.dot_color(), "#4285f4");
    }
}
