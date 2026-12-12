//! Pure state machine for Start / Search (`Win+S`) / TaskView (`Win+Tab`) / Switcher (`Alt+Tab`)
//! chord interception and `0xE8` Start-menu mask key handling (`native/src/shell/StartKey.cpp:17-193`).
//!
//! Hook installation stays out of unit tests so no live global keyboard hooks are created during verification.

/// Virtual-key codes matching Win32 `<WinUser.h>` and `StartKey.cpp:8-9`.
pub const VK_TAB: u32 = 0x09;
pub const VK_RETURN: u32 = 0x0D;
pub const VK_SHIFT: u32 = 0x10;
pub const VK_CONTROL: u32 = 0x11;
pub const VK_MENU: u32 = 0x12;
pub const VK_ESCAPE: u32 = 0x1B;
pub const VK_END: u32 = 0x23;
pub const VK_HOME: u32 = 0x24;
pub const VK_LEFT: u32 = 0x25;
pub const VK_UP: u32 = 0x26;
pub const VK_RIGHT: u32 = 0x27;
pub const VK_DOWN: u32 = 0x28;
pub const VK_S: u32 = 0x53;
pub const VK_LWIN: u32 = 0x5B;
pub const VK_RWIN: u32 = 0x5C;
pub const VK_UNUSED_MASK: u16 = 0xE8;

#[derive(Debug, Clone, Copy, Default)]
pub struct ModifierState {
    pub alt: bool,
    pub shift: bool,
    pub ctrl: bool,
    pub win: bool,
}

/// Whether a key event may have switched the input language or IME mode, so the dock's letter should be read again:
/// the IME keys (Hangul/Kana, Hanja/Kanji, IME on/off, Convert, NonConvert, the Japanese 0xF0-0xF6 keys such as
/// 半角/全角) and the switch chords Alt+Shift, Ctrl+Shift, Win+Space, Shift+Space and Ctrl+Space, all on key-up (the
/// IME acts on the key after this hook sees it). Not covered: Chinese IMEs set to switch with Caps Lock (reading on
/// every Caps Lock would cost more than it shows).
pub fn is_input_switch(vk: u32, down: bool, mods: ModifierState) -> bool {
    const VK_HANGUL: u32 = 0x15;
    const VK_IME_ON: u32 = 0x16;
    const VK_HANJA: u32 = 0x19;
    const VK_IME_OFF: u32 = 0x1A;
    const VK_CONVERT: u32 = 0x1C;
    const VK_NONCONVERT: u32 = 0x1D;
    const VK_SPACE: u32 = 0x20;
    if down {
        return false;
    }
    let shift = matches!(vk, VK_SHIFT | 0xA0 | 0xA1);
    let ctrl = matches!(vk, VK_CONTROL | 0xA2 | 0xA3);
    let alt = matches!(vk, VK_MENU | 0xA4 | 0xA5);
    matches!(vk, VK_HANGUL | VK_IME_ON | VK_HANJA | VK_IME_OFF | VK_CONVERT | VK_NONCONVERT | 0xF0..=0xF6)
        || (shift && (mods.alt || mods.ctrl))
        || ((alt || ctrl) && mods.shift)
        || (vk == VK_SPACE && (mods.win || mods.shift || mods.ctrl))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartKeyCommand {
    OpenStart,
    OpenSearch,
    OpenTaskView,
    SwitchCycle { reverse: bool },
    SwitchNavigate(u32),
    SwitchFinish { accept: bool },
}

#[derive(Debug)]
pub struct StartKeyState {
    pub take_start: bool,
    pub take_search: bool,
    pub switcher_enabled: bool,
    pub task_view_enabled: bool,
    held_win: Option<u32>,
    solo_win: bool,
    tab_held: bool,
    search_held: bool,
    switching: bool,
    alt_used: bool,
    consumed: [bool; 256],
}

impl StartKeyState {
    /// The Alt+Tab switcher is up (its keys are taken).
    pub fn switching(&self) -> bool {
        self.switching
    }
}

impl Default for StartKeyState {
    fn default() -> Self {
        Self {
            take_start: false,
            take_search: false,
            switcher_enabled: false,
            task_view_enabled: false,
            held_win: None,
            solo_win: false,
            tab_held: false,
            search_held: false,
            switching: false,
            alt_used: false,
            consumed: [false; 256],
        }
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct KeyReaction {
    pub swallow: bool,
    /// When `true`, caller injects [`VK_UNUSED_MASK`] (`0xE8`) down/up to suppress Windows' Start menu
    /// activation while completing the custom chord (`StartKey.cpp:156, 170, 184`).
    pub emit_mask_key: bool,
    /// Set when the physical Win key-up was swallowed: the caller must also inject a synthetic key-up for this
    /// VK (`KEYEVENTF_EXTENDEDKEY | KEYEVENTF_KEYUP`, `StartKey.cpp:156`) or the system keeps Win logically held.
    pub release_win_vk: Option<u32>,
    pub commands: Vec<StartKeyCommand>,
}

impl StartKeyState {
    /// Ends an active Alt+Tab switch session from outside the hook (`StartKey.cpp:88`).
    pub fn switch_ended(&mut self) {
        self.switching = false;
    }

    pub fn on_key(&mut self, vk: u32, down: bool, mods: ModifierState) -> KeyReaction {
        let mut out = KeyReaction::default();
        if vk >= 256 {
            return out;
        }

        if let Some(swallow) = self.handle_switcher(vk, down, mods, &mut out.commands) {
            out.swallow = swallow;
            return out;
        }

        let other_mods = mods.shift || mods.ctrl || mods.alt;
        if vk == VK_LWIN || vk == VK_RWIN {
            if down {
                if self.held_win.is_none() {
                    self.held_win = Some(vk);
                    self.solo_win = !other_mods;
                } else if self.held_win != Some(vk) {
                    self.solo_win = false;
                }
            } else if self.held_win == Some(vk) {
                self.held_win = None;
                if self.solo_win && !other_mods && self.take_start {
                    out.swallow = true;
                    out.emit_mask_key = true;
                    out.release_win_vk = Some(vk);
                    out.commands.push(StartKeyCommand::OpenStart);
                    return out;
                }
            }
        } else if vk == VK_TAB && !down && self.tab_held {
            self.tab_held = false;
            out.swallow = true;
            return out;
        } else if vk == VK_TAB
            && down
            && self.held_win.is_some()
            && !other_mods
            && self.task_view_enabled
        {
            self.solo_win = false;
            if !self.tab_held {
                self.tab_held = true;
                out.emit_mask_key = true;
                out.commands.push(StartKeyCommand::OpenTaskView);
            }
            out.swallow = true;
            return out;
        } else if vk == VK_S && !down && self.search_held {
            self.search_held = false;
            out.swallow = true;
            return out;
        } else if down {
            self.solo_win = false;
            // Plain Win+S opens Search; Win+Shift+S belongs to Windows Snipping Tool (`StartKey.cpp:180-189`).
            if vk == VK_S && self.held_win.is_some() && !other_mods && self.take_search {
                if !self.search_held {
                    self.search_held = true;
                    out.emit_mask_key = true;
                    out.commands.push(StartKeyCommand::OpenSearch);
                }
                out.swallow = true;
                return out;
            }
        }

        out
    }

    fn handle_switcher(
        &mut self,
        vk: u32,
        down: bool,
        mods: ModifierState,
        cmds: &mut Vec<StartKeyCommand>,
    ) -> Option<bool> {
        let idx = vk as usize;
        if !down && self.consumed[idx] {
            self.consumed[idx] = false;
            return Some(true);
        }
        let is_alt = matches!(vk, VK_MENU | 0xA4 | 0xA5);
        if !down && is_alt && self.alt_used {
            self.alt_used = false;
            if self.switching {
                cmds.push(StartKeyCommand::SwitchFinish { accept: true });
            }
            self.switching = false;
            return Some(false);
        }
        if !self.switcher_enabled || mods.ctrl || mods.win {
            if self.switching {
                cmds.push(StartKeyCommand::SwitchFinish { accept: false });
            }
            self.switching = false;
            return None;
        }
        if down && vk == VK_TAB && (mods.alt || self.switching) {
            self.switching = true;
            self.alt_used = true;
            self.consumed[idx] = true;
            cmds.push(StartKeyCommand::SwitchCycle {
                reverse: mods.shift,
            });
            return Some(true);
        }
        if !self.switching || !down {
            return None;
        }
        if vk == VK_ESCAPE || vk == VK_RETURN {
            self.switching = false;
            self.consumed[idx] = true;
            cmds.push(StartKeyCommand::SwitchFinish {
                accept: vk == VK_RETURN,
            });
            return Some(true);
        }
        if matches!(vk, VK_LEFT | VK_UP | VK_RIGHT | VK_DOWN | VK_HOME | VK_END) {
            self.consumed[idx] = true;
            cmds.push(StartKeyCommand::SwitchNavigate(vk));
            return Some(true);
        }
        let is_shift = matches!(vk, VK_SHIFT | 0xA0 | 0xA1);
        if !is_shift && !is_alt {
            self.switching = false;
            cmds.push(StartKeyCommand::SwitchFinish { accept: false });
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_key_solo_win_search_taskview_mask_and_switcher_flow() {
        let mut sk = StartKeyState {
            take_start: true,
            take_search: true,
            switcher_enabled: true,
            task_view_enabled: true,
            ..StartKeyState::default()
        };

        // Solo Win triggers OpenStart with 0xE8 mask key.
        assert!(!sk.on_key(VK_LWIN, true, ModifierState::default()).swallow);
        let rel = sk.on_key(VK_LWIN, false, ModifierState::default());
        assert!(rel.swallow && rel.emit_mask_key);
        assert_eq!(rel.release_win_vk, Some(VK_LWIN), "swallowed solo Win-up needs a synthetic Win-up");
        assert_eq!(rel.commands, vec![StartKeyCommand::OpenStart]);

        // Win+S triggers OpenSearch with mask key; Win+Shift+S passes through to Windows!
        sk.on_key(VK_LWIN, true, ModifierState { win: true, ..Default::default() });
        let win_s = sk.on_key(VK_S, true, ModifierState { win: true, ..Default::default() });
        assert!(win_s.swallow && win_s.emit_mask_key && win_s.release_win_vk.is_none());
        assert_eq!(win_s.commands, vec![StartKeyCommand::OpenSearch]);
        assert!(sk.on_key(VK_S, false, ModifierState::default()).swallow);
        assert!(!sk.on_key(VK_LWIN, false, ModifierState::default()).swallow);

        sk.on_key(VK_LWIN, true, ModifierState { win: true, ..Default::default() });
        let snip = sk.on_key(
            VK_S,
            true,
            ModifierState {
                win: true,
                shift: true,
                ..Default::default()
            },
        );
        assert!(!snip.swallow && snip.commands.is_empty());
        sk.on_key(VK_LWIN, false, ModifierState::default());

        // Win + Tab triggers OpenTaskView.
        sk.on_key(VK_LWIN, true, ModifierState { win: true, ..Default::default() });
        let win_tab = sk.on_key(VK_TAB, true, ModifierState { win: true, ..Default::default() });
        assert!(win_tab.swallow && win_tab.emit_mask_key);
        assert_eq!(win_tab.commands, vec![StartKeyCommand::OpenTaskView]);
        assert!(sk.on_key(VK_TAB, false, ModifierState::default()).swallow);
        assert!(!sk.on_key(VK_LWIN, false, ModifierState::default()).swallow);

        // Alt + Tab cycles switcher and external switch_ended resets state cleanly.
        let tab = sk.on_key(VK_TAB, true, ModifierState { alt: true, ..Default::default() });
        assert!(tab.swallow);
        assert_eq!(tab.commands, vec![StartKeyCommand::SwitchCycle { reverse: false }]);
        sk.switch_ended();
        let alt_up = sk.on_key(VK_MENU, false, ModifierState::default());
        assert!(alt_up.commands.is_empty());
    }
}


#[cfg(test)]
mod input_switch_tests {
    use super::*;

    #[test]
    fn ime_keys_and_switch_chords_on_key_up_only() {
        let none = ModifierState::default();
        assert!(is_input_switch(0x15, false, none), "Hangul up");
        assert!(!is_input_switch(0x15, true, none), "down is too early");
        assert!(is_input_switch(0x19, false, none) && is_input_switch(0x1C, false, none));
        assert!(is_input_switch(0xA0, false, ModifierState { alt: true, ..none }), "Alt+Shift");
        assert!(is_input_switch(VK_MENU, false, ModifierState { shift: true, ..none }), "Shift+Alt");
        assert!(is_input_switch(0xA3, false, ModifierState { shift: true, ..none }), "Shift+Ctrl");
        assert!(is_input_switch(0x20, false, ModifierState { win: true, ..none }), "Win+Space");
        assert!(!is_input_switch(0x20, false, none), "plain space");
        assert!(is_input_switch(0x20, false, ModifierState { shift: true, ..none }), "Shift+Space");
        assert!(is_input_switch(0x20, false, ModifierState { ctrl: true, ..none }), "Ctrl+Space");
        assert!(is_input_switch(0xF3, false, none), "半角/全角 up");
        assert!(is_input_switch(0x16, false, none) && is_input_switch(0x1A, false, none), "IME on/off");
        assert!(!is_input_switch(VK_SHIFT, false, none), "plain shift");
        assert!(!is_input_switch(0x41, false, ModifierState { alt: true, shift: true, ..none }), "a letter");
    }
}
