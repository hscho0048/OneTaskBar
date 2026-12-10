//! Pure state machine for Start / Search / TaskView (`Win+Tab`) / Switcher (`Alt+Tab`)
//! chord interception (`native/src/shell/StartKey.cpp:17-178`).
//!
//! Hook installation stays out of unit tests so no live global keyboard hooks are created during verification.

/// Virtual-key codes matching Win32 `<WinUser.h>`.
pub const VK_TAB: u32 = 0x09;
pub const VK_RETURN: u32 = 0x0D;
pub const VK_SHIFT: u32 = 0x10;
pub const VK_CONTROL: u32 = 0x11;
pub const VK_MENU: u32 = 0x12;
pub const VK_ESCAPE: u32 = 0x1B;
pub const VK_LEFT: u32 = 0x25;
pub const VK_UP: u32 = 0x26;
pub const VK_RIGHT: u32 = 0x27;
pub const VK_DOWN: u32 = 0x28;
pub const VK_HOME: u32 = 0x24;
pub const VK_END: u32 = 0x23;
pub const VK_LWIN: u32 = 0x5B;
pub const VK_RWIN: u32 = 0x5C;

#[derive(Debug, Clone, Copy, Default)]
pub struct ModifierState {
    pub alt: bool,
    pub shift: bool,
    pub ctrl: bool,
    pub win: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartKeyCommand {
    OpenStart,
    OpenTaskView,
    SwitchCycle { reverse: bool },
    SwitchNavigate(u32),
    SwitchFinish { accept: bool },
}

#[derive(Debug)]
pub struct StartKeyState {
    pub take_start: bool,
    pub switcher_enabled: bool,
    pub task_view_enabled: bool,
    held_win: Option<u32>,
    solo_win: bool,
    tab_held: bool,
    switching: bool,
    alt_used: bool,
    consumed: [bool; 256],
}

impl Default for StartKeyState {
    fn default() -> Self {
        Self {
            take_start: false,
            switcher_enabled: false,
            task_view_enabled: false,
            held_win: None,
            solo_win: false,
            tab_held: false,
            switching: false,
            alt_used: false,
            consumed: [false; 256],
        }
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct KeyReaction {
    pub swallow: bool,
    pub commands: Vec<StartKeyCommand>,
}

impl StartKeyState {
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
                out.commands.push(StartKeyCommand::OpenTaskView);
            }
            out.swallow = true;
            return out;
        } else if down && self.held_win.is_some() {
            self.solo_win = false;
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
    fn start_key_solo_win_and_alt_tab_switcher_flow() {
        let mut sk = StartKeyState {
            take_start: true,
            switcher_enabled: true,
            task_view_enabled: true,
            ..StartKeyState::default()
        };

        // Solo Win down + up triggers OpenStart without interfering with real OS hooks.
        assert!(!sk.on_key(VK_LWIN, true, ModifierState::default()).swallow);
        let rel = sk.on_key(VK_LWIN, false, ModifierState::default());
        assert!(rel.swallow);
        assert_eq!(rel.commands, vec![StartKeyCommand::OpenStart]);

        // Win + Tab triggers OpenTaskView and swallows Tab.
        sk.on_key(VK_LWIN, true, ModifierState { win: true, ..Default::default() });
        let win_tab = sk.on_key(VK_TAB, true, ModifierState { win: true, ..Default::default() });
        assert!(win_tab.swallow);
        assert_eq!(win_tab.commands, vec![StartKeyCommand::OpenTaskView]);
        assert!(sk.on_key(VK_TAB, false, ModifierState::default()).swallow);
        // Win release after chord should NOT open Start.
        assert!(!sk.on_key(VK_LWIN, false, ModifierState::default()).swallow);

        // Alt + Tab cycles switcher and releasing Alt finishes with accept=true.
        let tab = sk.on_key(VK_TAB, true, ModifierState { alt: true, ..Default::default() });
        assert!(tab.swallow);
        assert_eq!(tab.commands, vec![StartKeyCommand::SwitchCycle { reverse: false }]);
        assert!(sk.on_key(VK_TAB, false, ModifierState { alt: true, ..Default::default() }).swallow);
        let finish = sk.on_key(VK_MENU, false, ModifierState::default());
        assert_eq!(finish.commands, vec![StartKeyCommand::SwitchFinish { accept: true }]);
    }
}
