use crate::{engine_config, keyboard::Key};
use std::{
    collections::BTreeSet,
    num::NonZeroU8,
    time::{Duration, Instant},
};

pub const MODIFIERS: [(u8, u8); 3] = [(1, 0x10), (2, 0x11), (4, 0x12)];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shortcut {
    Display(usize),
    ToggleCursor,
}

pub fn shortcut_for_key(code: u8) -> Option<Shortcut> {
    match code {
        0x70..=0x7c => Some(Shortcut::Display(usize::from(code - 0x70))),
        0x4e => Some(Shortcut::ToggleCursor),
        _ => None,
    }
}

fn modifier(code: u8) -> u8 {
    match code {
        0x10 | 0xa0 | 0xa1 => 1,
        0x11 | 0xa2 | 0xa3 => 2,
        0x12 | 0xa4 | 0xa5 => 4,
        _ => 0,
    }
}

#[derive(Clone, Copy)]
pub struct Settings {
    bindings: [Option<NonZeroU8>; 256],
    delay: Duration,
    period: Duration,
    always_send_scancodes: bool,
}

impl Default for Settings {
    fn default() -> Self {
        let mut bindings = [None; 256];
        bindings[0x10] = NonZeroU8::new(0xa0);
        bindings[0x11] = NonZeroU8::new(0xa2);
        bindings[0x12] = NonZeroU8::new(0xa4);
        Self {
            bindings,
            delay: Duration::from_millis(500),
            period: Duration::from_secs_f64(1.0 / 24.9),
            always_send_scancodes: true,
        }
    }
}

impl Settings {
    pub fn read(config: &str) -> Self {
        let mut settings = Self {
            always_send_scancodes: engine_config::enabled(config, "always_send_scancodes"),
            ..Self::default()
        };
        if let Some(list) =
            engine_config::option(config, "keybindings").and_then(|list| bindings(&list))
        {
            for pair in list.chunks_exact(2) {
                settings.bindings[usize::from(pair[0].get())].get_or_insert(pair[1]);
            }
        }
        if engine_config::option(config, "key_rightalt_to_key_win").is_some()
            && engine_config::enabled(config, "key_rightalt_to_key_win")
        {
            settings.bindings[0xa5].get_or_insert(NonZeroU8::new(0x5b).unwrap());
        }
        if let Some(delay) =
            engine_config::option(config, "key_repeat_delay").and_then(|v| v.parse::<u32>().ok())
        {
            settings.delay = Duration::from_millis(u64::from(delay));
        }
        if let Some(period) = engine_config::option(config, "key_repeat_frequency")
            .and_then(|v| v.parse::<f64>().ok())
            .filter(|rate| rate.is_finite() && *rate > 0.0)
            .and_then(|rate| Duration::try_from_secs_f64(rate.recip()).ok())
        {
            settings.period = period;
        }
        settings
    }

    fn map(&self, code: u8) -> u8 {
        self.bindings[usize::from(code)].map_or(code, NonZeroU8::get)
    }
}

fn bindings(list: &str) -> Option<Vec<NonZeroU8>> {
    let contents = list.strip_prefix('[')?.strip_suffix(']')?.trim();
    if contents.is_empty() {
        return Some(Vec::new());
    }
    let values = contents
        .strip_suffix(',')
        .unwrap_or(contents)
        .split(',')
        .map(|item| {
            let item = item.trim();
            let item = if let Some(quoted) = item.strip_prefix('"') {
                quoted.strip_suffix('"')?
            } else {
                item
            };
            item.strip_prefix("0x")
                .map_or_else(|| item.parse::<u8>(), |hex| u8::from_str_radix(hex, 16))
                .ok()
                .filter(|&code| code <= 254)
                .and_then(NonZeroU8::new)
        });
    let parsed: Vec<_> = values.collect::<Option<_>>()?;
    (parsed.len() % 2 == 0).then_some(parsed)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stroke {
    pub code: u8,
    pub release: bool,
    pub synthetic: u8,
    pub packet_flags: u8,
    pub always_send_scancodes: bool,
}

struct Repeat {
    key: Key,
    next: Instant,
}

#[derive(Default)]
pub struct Keyboard {
    settings: Settings,
    held: BTreeSet<(u8, u8)>,
    shortcut_held: BTreeSet<u8>,
    repeat: Option<Repeat>,
}

impl Keyboard {
    pub fn new(settings: Settings) -> Self {
        Self {
            settings,
            ..Self::default()
        }
    }

    fn stroke(&self, key: &Key) -> Stroke {
        let code = self.settings.map(key.code);
        let synthetic = if key.release || modifier(key.code) != 0 {
            0
        } else {
            let held = self.held.iter().fold(modifier(code), |mask, &(code, _)| {
                mask | modifier(self.settings.map(code))
            });
            key.modifiers & 0b111 & !held
        };
        Stroke {
            code,
            release: key.release,
            synthetic,
            packet_flags: key.flags,
            always_send_scancodes: self.settings.always_send_scancodes,
        }
    }

    pub fn held_modifiers(&self) -> u8 {
        self.held.iter().fold(0, |mask, &(code, _)| {
            mask | modifier(self.settings.map(code))
        })
    }

    pub fn update<E>(
        &mut self,
        key: Key,
        now: Instant,
        send: impl FnOnce(Stroke) -> Result<(), E>,
    ) -> Result<Option<Shortcut>, E> {
        let id = (key.code, key.flags);
        if self.shortcut_held.contains(&key.code) {
            if key.release {
                self.shortcut_held.remove(&key.code);
            }
            return Ok(None);
        }
        if self.held.contains(&id) != key.release {
            return Ok(None);
        }
        if !key.release {
            if let Some(shortcut) = shortcut_for_key(key.code).filter(|_| self.held_modifiers() == 0b111) {
                self.shortcut_held.insert(key.code);
                return Ok(Some(shortcut));
            }
        }
        send(self.stroke(&key))?;
        if key.release {
            self.held.remove(&id);
            if self
                .repeat
                .as_ref()
                .is_some_and(|r| (r.key.code, r.key.flags) == id)
            {
                self.repeat = None;
            }
        } else {
            self.held.insert(id);
            // Like Sunshine, only the most recently pressed key repeats.
            self.repeat = if self.settings.delay.is_zero() {
                None
            } else {
                now.checked_add(self.settings.delay)
                    .map(|next| Repeat { key, next })
            };
        }
        Ok(None)
    }

    pub fn poll<E>(
        &mut self,
        now: Instant,
        send: impl FnOnce(Stroke) -> Result<(), E>,
    ) -> Result<(), E> {
        if let Some(repeat) = self.repeat.take() {
            if now < repeat.next {
                self.repeat = Some(repeat);
            } else {
                send(self.stroke(&repeat.key))?;
                // A stalled stream must not emit a burst of overdue key presses.
                self.repeat = now
                    .checked_add(self.settings.period)
                    .map(|next| Repeat { next, ..repeat });
            }
        }
        Ok(())
    }

    fn release(&self, code: u8, flags: u8) -> Stroke {
        Stroke {
            code: self.settings.map(code),
            release: true,
            synthetic: 0,
            packet_flags: flags,
            always_send_scancodes: self.settings.always_send_scancodes,
        }
    }

    pub fn releases(&self) -> impl Iterator<Item = Stroke> + '_ {
        self.held
            .iter()
            .map(|&(code, flags)| self.release(code, flags))
    }

    pub fn cancel_repeat(&mut self) {
        self.repeat = None;
    }

    pub fn release_held<E>(
        &mut self,
        mut send: impl FnMut(Stroke) -> Result<(), E>,
    ) -> Result<(), E> {
        self.shortcut_held.clear();
        while let Some(&(code, flags)) = self.held.first() {
            send(self.release(code, flags))?;
            self.held.pop_first();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: u8, flags: u8, modifiers: u8, release: bool) -> Key {
        Key {
            code,
            flags,
            modifiers,
            release,
        }
    }

    #[test]
    fn host_shortcuts_require_held_modifiers_and_consume_press_repeat_and_release() {
        let now = Instant::now();
        let mut keyboard = Keyboard::new(Settings::read("key_repeat_delay=0"));
        let mut forwarded = Vec::new();
        let mut dispatch = |packet| {
            keyboard.update(packet, now, |stroke| {
                forwarded.push((stroke.code, stroke.release));
                Ok::<_, ()>(())
            }).unwrap()
        };
        // Client modifier hints alone are used for normal typing.
        assert_eq!(dispatch(key(b'N', 0, 7, false)), None);
        assert_eq!(dispatch(key(b'N', 0, 0, true)), None);
        for code in [0xa3, 0xa5, 0xa0, 0xa1] {
            assert_eq!(dispatch(key(code, 0, 0, false)), None);
        }
        assert_eq!(dispatch(key(0xa0, 0, 0, true)), None);
        assert_eq!(dispatch(key(0x7c, 0, 0, false)), Some(Shortcut::Display(12)));
        assert_eq!(dispatch(key(b'N', 0, 0, false)), Some(Shortcut::ToggleCursor));
        assert_eq!(dispatch(key(b'N', 1, 0, false)), None);
        assert_eq!(dispatch(key(0xa1, 0, 0, true)), None);
        assert_eq!(dispatch(key(b'N', 1, 0, true)), None);
        assert_eq!(dispatch(key(0x7c, 0, 0, true)), None);
        assert_eq!(
            forwarded,
            [(b'N', false), (b'N', true), (0xa3, false), (0xa5, false), (0xa0, false),
             (0xa1, false), (0xa0, true), (0xa1, true)]
        );
    }

    #[test]
    fn bindings_use_sunshine_defaults_and_first_insert_wins() {
        let settings = Settings::read(
            "keybindings = [\n 0x41, \"0x42\", # comment\n 65, 67, 165, 164, 16, 161\n]\nkey_rightalt_to_key_win = on",
        );
        assert_eq!(
            (settings.map(0x41), settings.map(0xa5), settings.map(0x10)),
            (0x42, 0xa4, 0xa0)
        );
        assert_eq!(Settings::read("key_rightalt_to_key_win=on").map(0xa5), 0x5b);
        for invalid in ["[65,66,67]", "[65,66,66,256]", "[65,,66]", "[65,-1]"] {
            let settings = Settings::read(&format!("keybindings = {invalid}"));
            assert_eq!(settings.map(65), 65);
        }
    }

    #[test]
    fn held_flags_and_synthetic_modifiers_follow_mapped_windows_keys() {
        let now = Instant::now();
        let mut keyboard = Keyboard::new(Settings::read("keybindings=[65,66]\nkey_repeat_delay=0"));
        let mut events = Vec::new();
        for packet in [
            key(0xa0, 0, 0, false),
            key(0xa1, 0, 0, false),
            key(0xa0, 0, 0, true),
            key(65, 1, 3, false),
            key(65, 1, 3, false),
            key(65, 2, 0, true),
            key(65, 2, 1, false),
            key(65, 1, 0, true),
        ] {
            keyboard
                .update(packet, now, |stroke| {
                    events.push(stroke);
                    Ok::<_, ()>(())
                })
                .unwrap();
        }
        assert_eq!(
            events
                .iter()
                .map(|s| (s.code, s.release, s.synthetic))
                .collect::<Vec<_>>(),
            [
                (0xa0, false, 0),
                (0xa1, false, 0),
                (0xa0, true, 0),
                (66, false, 2),
                (66, false, 0),
                (66, true, 0),
            ]
        );
        assert_eq!(
            keyboard.releases().map(|s| s.code).collect::<Vec<_>>(),
            [66, 0xa1]
        );
        keyboard
            .poll(now + Duration::from_secs(1), |_| panic!("repeat disabled"))
            .unwrap_or_else(|()| unreachable!());
    }

    #[test]
    fn repeat_switches_to_newest_key_and_stops_on_release() {
        let mut keyboard = Keyboard::new(Settings::read(
            "keybindings=[65,66]\nkey_repeat_delay=100\nkey_repeat_frequency=20",
        ));
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut events = Vec::new();
        let mut capture = |stroke: Stroke| {
            events.push((stroke.code, stroke.release));
            Ok::<_, ()>(())
        };
        keyboard
            .update(key(65, 1, 0, false), at(0), &mut capture)
            .unwrap();
        keyboard
            .update(key(65, 1, 0, false), at(90), &mut capture)
            .unwrap();
        keyboard.poll(at(99), &mut capture).unwrap();
        keyboard.poll(at(100), &mut capture).unwrap();
        keyboard.poll(at(149), &mut capture).unwrap();
        keyboard.poll(at(150), &mut capture).unwrap();
        keyboard
            .update(key(67, 1, 0, false), at(151), &mut capture)
            .unwrap();
        keyboard.poll(at(250), &mut capture).unwrap();
        keyboard.poll(at(251), &mut capture).unwrap();
        keyboard
            .update(key(67, 1, 0, true), at(252), &mut capture)
            .unwrap();
        keyboard.poll(at(400), &mut capture).unwrap();
        assert_eq!(
            events,
            [
                (66, false),
                (66, false),
                (66, false),
                (67, false),
                (67, false),
                (67, true)
            ]
        );
    }
}
