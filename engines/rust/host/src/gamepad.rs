use crate::engine_config::option;
use crate::gamepad_report::{self as report, Ds4Report, Event, State, BACK, GUIDE, MAX_PADS};
use anyhow::Result;
use std::{
    collections::VecDeque,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Condvar, Mutex,
    },
    thread,
    time::{Duration, Instant},
};
use vigem_rust::{
    BusError, Client, ClientError, Ds4Notification, DualShock4, NotificationReceiver, Ready,
    TargetHandle, X360Notification, Xbox360,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Model {
    Auto,
    Xbox,
    DualShock,
    DualSense,
}

const SUPPORTED_MODELS: [(&str, Model); 4] = [
    ("auto", Model::Auto),
    ("x360", Model::Xbox),
    ("ds4", Model::DualShock),
    ("ds5", Model::DualSense),
];

fn configured_model(name: Option<&str>) -> Model {
    SUPPORTED_MODELS.iter()
        .find_map(|&(option, model)| (Some(option) == name).then_some(model))
        .unwrap_or(SUPPORTED_MODELS[0].1)
}

#[derive(Clone, Copy)]
pub struct Settings {
    enabled: bool,
    client_override: bool,
    model: Model,
    motion_as_ds4: bool,
    touch_as_ds4: bool,
    back_as_touch: bool,
    back_timeout: Option<Duration>,
}

impl Default for Settings {
    fn default() -> Self {
        Self::read("")
    }
}
impl Settings {
    pub fn read(config: &str) -> Self {
        let flag = |key| {
            option(config, key).is_none_or(|v| {
                matches!(v.as_str(), "true" | "yes" | "enable" | "enabled" | "on")
                    || v.contains('1')
            })
        };
        Self {
            enabled: flag("controller"),
            client_override: flag("client_gamepad_override"),
            model: configured_model(option(config, "gamepad").as_deref()),
            motion_as_ds4: flag("motion_as_ds4"),
            touch_as_ds4: flag("touchpad_as_ds4"),
            back_as_touch: flag("ds4_back_as_touchpad_click"),
            back_timeout: option(config, "back_button_timeout")
                .and_then(|v| v.parse::<u64>().ok())
                .map(Duration::from_millis),
        }
    }
    pub fn client_modes(self) -> &'static str {
        if !self.enabled || !self.client_override { return "none"; }
        Self::available_modes(Client::connect().is_ok(), crate::usb_gamepad::available())
    }

    fn available_modes(vigem: bool, usb: bool) -> &'static str {
        match (vigem, usb) {
            (true, true) => "auto,x360,ds4,ds5",
            (true, false) => "auto,x360,ds4",
            (false, true) => "auto,ds5",
            (false, false) => "none",
        }
    }

    pub fn for_client(mut self, declared: Option<&str>) -> Self {
        // Sunshine Foundation carries this session preference on /launch and /resume.
        if self.client_override {
            if let Some((_, model)) = SUPPORTED_MODELS.iter().find(|(name, _)| Some(*name) == declared) {
                self.model = *model;
            }
        }
        self
    }

    pub fn feature_flags(self) -> u8 {
        self.touch_feature_flags(
            || Client::connect().is_ok(),
            crate::usb_gamepad::supports_extended_input,
        )
    }

    fn touch_feature_flags(self, vigem: impl FnOnce() -> bool, usb: impl FnOnce() -> bool) -> u8 {
        let supported = self.enabled
            && match self.model {
                Model::Auto => vigem() || usb(),
                Model::DualShock => vigem(),
                Model::DualSense => usb(),
                Model::Xbox => false,
            };
        if supported {
            2
        } else {
            0
        }
    }
    fn dualshock(self, kind: u8, caps: u16) -> bool {
        match (self.model, kind) {
            (Model::DualShock, _) | (Model::Auto, 2) => true,
            (Model::Xbox | Model::DualSense, _) | (Model::Auto, 1) => false,
            _ => (self.motion_as_ds4 && caps & 0x30 != 0) || (self.touch_as_ds4 && caps & 8 != 0),
        }
    }
}

#[derive(Clone, Copy)]
pub enum Feedback {
    Rumble { index: u16, motors: [u8; 2] },
    // The shared protocol defines trigger feedback; Windows ViGEm has no producer.
    #[allow(dead_code)]
    RumbleTriggers {
        index: u16,
        left: u16,
        right: u16,
    },
    Light {
        index: u16,
        color: [u8; 3],
    },
    Motion {
        index: u16,
        kind: u8,
    },
    AdaptiveTriggers {
        index: u16,
        event_flags: u8,
        type_left: u8,
        type_right: u8,
        left: [u8; 10],
        right: [u8; 10],
    },
}
impl Feedback {
    pub fn payload(self) -> (u16, [u8; 25], usize) {
        let mut bytes = [0; 25];
        match self {
            Self::Rumble {
                index,
                motors: [large, small],
            } => {
                bytes[..4].copy_from_slice(&0x00c0ffeeu32.to_le_bytes());
                bytes[4..6].copy_from_slice(&index.to_le_bytes());
                bytes[7] = large;
                bytes[9] = small;
                (0x010b, bytes, 10)
            }
            Self::Light { index, color } => {
                bytes[..2].copy_from_slice(&index.to_le_bytes());
                bytes[2..5].copy_from_slice(&color);
                (0x5502, bytes, 5)
            }
            Self::Motion { index, kind } => {
                bytes[..2].copy_from_slice(&index.to_le_bytes());
                bytes[2..4].copy_from_slice(&100u16.to_le_bytes());
                bytes[4] = kind;
                (0x5501, bytes, 5)
            }
            Self::RumbleTriggers { index, left, right } => {
                bytes[..2].copy_from_slice(&index.to_le_bytes());
                bytes[2..4].copy_from_slice(&left.to_le_bytes());
                bytes[4..6].copy_from_slice(&right.to_le_bytes());
                (0x5500, bytes, 6)
            }
            Self::AdaptiveTriggers {
                index,
                event_flags,
                type_left,
                type_right,
                left,
                right,
            } => {
                bytes[0..2].copy_from_slice(&index.to_le_bytes());
                bytes[2] = event_flags;
                bytes[3] = type_left;
                bytes[4] = type_right;
                bytes[5..15].copy_from_slice(&left);
                bytes[15..25].copy_from_slice(&right);
                (0x5503, bytes, 25)
            }
        }
    }
}

pub struct Gamepads {
    settings: Settings,
    worker: Option<Worker>,
}
impl Default for Gamepads {
    fn default() -> Self {
        Self::new(Settings::default())
    }
}
#[derive(Default)]
struct InputQueue {
    events: Mutex<VecDeque<(usize, Event)>>,
    ready: Condvar,
}

impl InputQueue {
    fn push(&self, slot: usize, event: Event) {
        let mut queue = self.events.lock().unwrap_or_else(|e| e.into_inner());
        queue.push_back((slot, event));
        if queue.len() > 128 {
            // Attachment can take seconds. Preserve each slot's final lifecycle and button state
            // without detaching a device solely because motion or stick samples arrived quickly.
            #[derive(Default)]
            struct Pending {
                remove: bool,
                arrival: Option<Event>,
                state: Option<Event>,
                touched: bool,
                motion: [Option<Event>; 2],
                battery: Option<Event>,
            }
            let mut slots: [Pending; MAX_PADS] = std::array::from_fn(|_| Pending::default());
            for (id, sample) in queue.drain(..) {
                let pending = &mut slots[id];
                match sample {
                    Event::Remove => {
                        *pending = Pending {
                            remove: true,
                            ..Pending::default()
                        }
                    }
                    Event::Arrive { .. } => pending.arrival = Some(sample),
                    Event::State(_) => pending.state = Some(sample),
                    Event::Touch { .. } => pending.touched = true,
                    Event::Motion {
                        kind: k @ 1..=2, ..
                    } => pending.motion[usize::from(k - 1)] = Some(sample),
                    Event::Motion { .. } => (),
                    Event::Battery { .. } => pending.battery = Some(sample),
                }
            }
            for (id, pending) in slots.into_iter().enumerate() {
                if pending.remove {
                    queue.push_back((id, Event::Remove));
                }
                let cancel = pending.touched.then_some(Event::Touch {
                    kind: 7,
                    id: 0,
                    xy: [0.; 2],
                });
                for item in [
                    pending.arrival,
                    pending.state,
                    cancel,
                    pending.motion[0],
                    pending.motion[1],
                    pending.battery,
                ]
                .into_iter()
                .flatten()
                {
                    queue.push_back((id, item));
                }
            }
        }
        self.ready.notify_one();
    }
    fn next(&self, stop: &AtomicBool) -> Option<(usize, Event)> {
        let lock = self.events.lock().unwrap_or_else(|e| e.into_inner());
        let (mut lock, _) = self
            .ready
            .wait_timeout_while(lock, Duration::from_millis(8), |queue| {
                queue.is_empty() && !stop.load(Ordering::Acquire)
            })
            .unwrap_or_else(|e| e.into_inner());
        if stop.load(Ordering::Acquire) {
            None
        } else {
            lock.pop_front()
        }
    }
}

struct Worker {
    input: Arc<InputQueue>,
    feedback: mpsc::Receiver<Feedback>,
    stop: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}
impl Drop for Worker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.input.ready.notify_one();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Gamepads {
    pub fn new(settings: Settings) -> Self {
        Self {
            settings,
            worker: None,
        }
    }
    pub fn dispatch(&mut self, index: usize, event: Event) {
        if !self.settings.enabled || index >= MAX_PADS {
            return;
        }
        if self.worker.is_none() {
            if !matches!(event, Event::Arrive { .. } | Event::State(_)) {
                return;
            }
            let input = Arc::new(InputQueue::default());
            let pending = input.clone();
            let (feedback, returned) = mpsc::channel();
            let stop = Arc::new(AtomicBool::new(false));
            let stopped = stop.clone();
            let settings = self.settings;
            match thread::Builder::new()
                .name("piulink-gamepads".into())
                .spawn(move || run(settings, pending, feedback, stopped))
            {
                Ok(thread) => {
                    self.worker = Some(Worker {
                        input,
                        feedback: returned,
                        stop,
                        thread: Some(thread),
                    })
                }
                Err(error) => {
                    eprintln!("Starting gamepad input: {error}");
                    return;
                }
            }
        }
        let worker = self.worker.as_ref().unwrap();
        worker.input.push(index, event);
    }
    pub fn feedback(&self) -> Option<Feedback> {
        self.worker.as_ref()?.feedback.try_recv().ok()
    }
}

enum Device {
    DualSense(crate::usb_gamepad::DualSense),
    Xbox {
        target: TargetHandle<Xbox360, Ready>,
        notifications: Option<NotificationReceiver<X360Notification>>,
    },
    DualShock {
        target: TargetHandle<DualShock4, Ready>,
        notifications: Option<NotificationReceiver<Ds4Notification>>,
        state: Ds4Report,
        timestamp: Instant,
    },
}

struct Pad {
    device: Device,
    arrival: Arrival,
    state: State,
    motors: [u8; 2],
    color: [u8; 3],
    hold: Option<Instant>,
    guide: Option<Instant>,
    back_released: bool,
    retry_at: Option<Instant>,
    gone: bool,
}

impl Pad {
    fn allocate(
        slot: usize,
        connection: &mut Option<Client>,
        settings: Settings,
        arrival: Arrival,
    ) -> Result<Self> {
        let usb_pad = || {
            crate::usb_gamepad::DualSense::open(slot)
                .map(|pad| Self::with_device(Device::DualSense(pad)))
        };
        if settings.model == Model::DualSense {
            return usb_pad();
        }
        let prefer_usb = arrival.prefers_usb(settings);
        let attempted = prefer_usb && crate::usb_gamepad::available();
        if attempted {
            if let Ok(pad) = usb_pad() {
                return Ok(pad);
            }
        }
        let vigem = (|| -> Result<Self> {
            if connection.is_none() {
                *connection = Some(Client::connect()?);
            }
            Self::open(
                connection.as_ref().unwrap(),
                settings.dualshock(arrival.kind, arrival.capabilities),
            )
        })();
        if vigem.is_err()
            && settings.model == Model::Auto
            && !attempted
            && crate::usb_gamepad::available()
        {
            if let Ok(pad) = usb_pad() {
                return Ok(pad);
            }
        }
        vigem
    }
    fn open(bus: &Client, ds4: bool) -> Result<Self> {
        let timeout = Duration::from_secs(1);
        let device = if ds4 {
            let target = bus
                .new_ds4_target()
                .plug()?
                .wait_for_ready_timeout(timeout)?;
            let notifications = target.register_notification().ok();
            Device::DualShock {
                target,
                notifications,
                state: Ds4Report::default(),
                timestamp: Instant::now(),
            }
        } else {
            let target = bus
                .new_x360_target()
                .plug()?
                .wait_for_ready_timeout(timeout)?;
            let notifications = target.register_notification().ok();
            Device::Xbox {
                target,
                notifications,
            }
        };
        Ok(Self::with_device(device))
    }
    fn with_device(device: Device) -> Self {
        Self {
            device,
            arrival: Arrival::default(),
            state: State::default(),
            motors: [0; 2],
            color: [0; 3],
            hold: None,
            guide: None,
            back_released: false,
            retry_at: None,
            gone: false,
        }
    }
    fn send(&mut self, settings: Settings, now: Instant) {
        let mut state = self.state;
        if self.back_released {
            state.buttons &= !BACK;
        }
        if self.guide.is_some() {
            state.buttons |= GUIDE;
        }
        let result = match &mut self.device {
            Device::DualSense(target) => {
                self.gone = !target.update(state);
                return;
            }
            Device::Xbox { target, .. } => target.update(&report::x360(state)),
            Device::DualShock {
                target,
                state: ds4,
                timestamp,
                ..
            } => {
                ds4.state(
                    state,
                    settings.model == Model::DualShock && settings.back_as_touch,
                );
                ds4.report.timestamp = ds4.report.timestamp.wrapping_add(
                    (now.saturating_duration_since(*timestamp).as_nanos() / 5333) as u16,
                );
                *timestamp = now;
                target.update_ex(&ds4.report)
            }
        };
        match result {
            Ok(()) => self.retry_at = None,
            Err(ClientError::Bus(BusError::DeviceGone { .. })) => self.gone = true,
            Err(error) => {
                if self.retry_at.is_none() {
                    eprintln!("Sending Windows gamepad report: {error}");
                }
                self.retry_at = Some(now + Duration::from_millis(100));
            }
        }
    }
    fn apply(&mut self, event: Event, settings: Settings) {
        let now = Instant::now();
        match event {
            Event::State(state) => {
                if state.buttons & BACK == 0 {
                    self.back_released = false;
                    self.hold = None;
                } else if self.state.buttons & BACK == 0 {
                    self.hold = settings
                        .back_timeout
                        .and_then(|timeout| now.checked_add(timeout));
                }
                self.state = state;
            }
            _ => {
                if let Device::DualSense(target) = &self.device {
                    self.gone |= !target.send_event(event, self.arrival.capabilities);
                    return;
                }
                let Device::DualShock { state, .. } = &mut self.device else {
                    return;
                };
                match event {
                    Event::Touch { kind, id, xy } => state.touch(kind, id, xy),
                    Event::Motion { kind, axes } => state.motion(kind, axes),
                    Event::Battery { kind, percentage } => state.battery(kind, percentage),
                    _ => return,
                }
            }
        }
        self.send(settings, now);
    }
    fn tick(&mut self, settings: Settings, now: Instant) {
        if self.hold.is_some_and(|when| now >= when) {
            self.hold = None;
            self.back_released = true;
            self.send(settings, now);
            self.guide = Some(now + Duration::from_millis(100));
            self.send(settings, now);
        }
        let release = self.guide.is_some_and(|when| now >= when);
        if release {
            self.guide = None;
        }
        let repeat = matches!(&self.device, Device::DualShock { timestamp, .. }
            if now.saturating_duration_since(*timestamp) >= Duration::from_millis(100));
        if release || repeat || self.retry_at.is_some_and(|when| now >= when) {
            self.send(settings, now);
        }
    }
    fn announce_motion(&self, index: u16, output: &mpsc::Sender<Feedback>) {
        for (kind, flag) in [(1, 0x10), (2, 0x20)] {
            let enabled = match &self.device {
                Device::DualShock { .. } => true,
                Device::DualSense(target) => {
                    target.extended() && self.arrival.capabilities & flag != 0
                }
                Device::Xbox { .. } => false,
            };
            if enabled {
                let _ = output.send(Feedback::Motion { index, kind });
            }
        }
    }

    fn feedback(&mut self, index: u16, output: &mpsc::Sender<Feedback>) {
        let native = matches!(self.device, Device::DualSense(_));
        if let Device::DualSense(target) = &self.device {
            if let Some(effects) = target.adaptive_triggers(index) {
                if self.arrival.dualsense() {
                    let _ = output.send(effects);
                }
            }
        }
        for _ in 0..4 {
            let message = match &self.device {
                Device::DualSense(target) => target.feedback(),
                Device::Xbox { notifications, .. } => notifications
                    .as_ref()
                    .and_then(|rx| rx.try_recv().ok())
                    .map(|v| ([v.large_motor, v.small_motor], None)),
                Device::DualShock { notifications, .. } => notifications
                    .as_ref()
                    .and_then(|rx| rx.try_recv().ok())
                    .map(|v| {
                        (
                            [v.large_motor, v.small_motor],
                            Some([v.lightbar.red, v.lightbar.green, v.lightbar.blue]),
                        )
                    }),
            };
            let Some((motors, color)) = message else {
                break;
            };
            if motors != self.motors
                && (!native || !self.arrival.announced || self.arrival.capabilities & 2 != 0)
            {
                let _ = output.send(Feedback::Rumble { index, motors });
                self.motors = motors;
            }
            if let Some(color) = color.filter(|color| {
                *color != self.color
                    && (!native || !self.arrival.announced || self.arrival.capabilities & 0x80 != 0)
            }) {
                let _ = output.send(Feedback::Light { index, color });
                self.color = color;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn touch_capability_requires_a_reachable_virtual_controller_driver() {
        let auto = Settings::read("gamepad=auto");
        assert_eq!(auto.touch_feature_flags(|| false, || false), 0);
        assert_eq!(auto.touch_feature_flags(|| true, || false), 2);
        assert_eq!(auto.touch_feature_flags(|| false, || true), 2);
        for config in ["gamepad=x360", "controller=disabled"] {
            assert_eq!(
                Settings::read(config).touch_feature_flags(
                    || panic!("probe unnecessary"),
                    || panic!("probe unnecessary")
                ),
                0
            );
        }
    }

    #[test]
    fn failed_allocation_preserves_the_reported_controller_for_the_next_state() {
        let settings = Settings::default();
        let mut slot = Arrival::default();
        assert!(slot.observe(Event::Arrive { kind: 2, capabilities: 0x0438 }));
        // A failed first allocation leaves no Pad. A State message carries no type.
        assert!(slot.observe(Event::State(State::default())));
        assert!(slot.dualsense());
        assert!(slot.prefers_usb(settings));
        assert!(!slot.prefers_usb(Settings::read("gamepad=x360")));
        assert!(settings.dualshock(slot.kind, slot.capabilities));
        assert!(!slot.observe(Event::Remove));
        assert!(slot.observe(Event::State(State::default())));
        assert!(!slot.dualsense());
        assert!(!settings.dualshock(slot.kind, slot.capabilities));
    }

    #[test]
    fn rumble_trigger_feedback_matches_sunshine_wire_data() {
        let (kind, bytes, len) = Feedback::RumbleTriggers {
            index: 0x1234,
            left: 0x5678,
            right: 0x9abc,
        }
        .payload();
        assert_eq!(kind, 0x5500);
        assert_eq!(len, 6);
        assert_eq!(&bytes[..len], &[0x34, 0x12, 0x78, 0x56, 0xbc, 0x9a]);
    }

    #[test]
    fn client_gamepad_preference_is_local_to_each_session_and_respects_host_policy() {
        let host = Settings::read("gamepad=x360");
        assert!(host.for_client(Some("ds4")).dualshock(1, 0));
        assert!(host.for_client(Some("ds5")).model == Model::DualSense);
        assert_eq!(
            host.for_client(Some("ds5"))
                .touch_feature_flags(|| panic!("DS5 does not use ViGEm"), || true),
            2
        );
        assert!(!host.for_client(None).dualshock(2, 0));
        let fixed = Settings::read("gamepad=ds4\nclient_gamepad_override=disabled");
        assert!(fixed.for_client(Some("x360")).dualshock(1, 0));
    }

    #[test]
    fn adaptive_trigger_feedback_matches_sunshine_wire_data() {
        let left = [0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x19];
        let right = [0x20, 0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x28, 0x29];
        let (kind, bytes, len) = Feedback::AdaptiveTriggers {
            index: 0x1234,
            event_flags: 0x08,
            type_left: 0x01,
            type_right: 0x02,
            left,
            right,
        }
        .payload();
        assert_eq!(kind, 0x5503);
        assert_eq!(len, 25);
        assert_eq!(
            &bytes[..len],
            &[
                0x34, 0x12, 0x08, 0x01, 0x02, 0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18,
                0x19, 0x20, 0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x28, 0x29
            ]
        );
    }

    #[test]
    fn sustained_input_during_attach_preserves_identity_release_and_neutral_state() {
        let q = InputQueue::default();
        q.push(
            6,
            Event::Arrive {
                kind: 2,
                capabilities: 0x400,
            },
        );
        q.push(
            6,
            Event::State(State {
                buttons: 0x1000,
                ..Default::default()
            }),
        );
        q.push(
            5,
            Event::Arrive {
                kind: 1,
                capabilities: 0,
            },
        );
        q.push(5, Event::Remove);
        for _ in 0..2000 {
            q.push(
                6,
                Event::Motion {
                    kind: 2,
                    axes: [1.; 3],
                },
            );
        }
        q.push(6, Event::State(State::default()));
        let pending = q.events.lock().unwrap();
        assert!(pending.len() <= 128);
        assert!(pending.iter().any(|e| matches!(
            e,
            (
                6,
                Event::Arrive {
                    capabilities: 0x400,
                    ..
                }
            )
        )));
        assert!(!pending
            .iter()
            .any(|e| matches!(e, (6, Event::Remove) | (5, Event::Arrive { .. }))));
        assert!(pending.iter().any(|e| matches!(e, (5, Event::Remove))));
        assert!(matches!(pending.back(),Some((6,Event::State(s))) if s.buttons==0));
    }

    #[test]
    fn native_dualsense_delivers_only_negotiated_input_and_feedback() {
        for enabled in [false, true] {
            crate::usb_gamepad::tests::extended_roundtrip(
                |target| {
                    let mut pad = Pad::with_device(Device::DualSense(target));
                    pad.arrival = Arrival {
                        announced: true,
                        kind: 2,
                        capabilities: if enabled { 0x04fa } else { 0 },
                    };
                    let settings = Settings::default();
                    pad.apply(
                        Event::Touch {
                            kind: 1,
                            id: 19,
                            xy: [0.25, 0.75],
                        },
                        settings,
                    );
                    pad.apply(
                        Event::Motion {
                            kind: 2,
                            axes: [3., 4., 5.],
                        },
                        settings,
                    );
                    pad.apply(
                        Event::Battery {
                            kind: 3,
                            percentage: 72,
                        },
                        settings,
                    );
                    let (send, recv) = mpsc::channel();
                    pad.announce_motion(7, &send);
                    pad.feedback(7, &send);
                    let messages: Vec<_> = recv.try_iter().map(Feedback::payload).collect();
                    if !enabled {
                        assert!(messages.is_empty());
                        return;
                    }
                    assert_eq!(
                        messages.iter().map(|m| m.0).collect::<Vec<_>>(),
                        [0x5501, 0x5501, 0x5503, 0x010b, 0x5502]
                    );
                    assert_eq!(messages[0].1[4], 1);
                    assert_eq!(messages[1].1[4], 2);
                    let effect = messages[2].1;
                    assert_eq!(&effect[..5], &[7, 0, 12, 0xa0, 0xab]);
                    assert_eq!(&effect[5..15], &(0xa1..=0xaa).collect::<Vec<_>>());
                    assert_eq!(&effect[15..25], &(0xac..=0xb5).collect::<Vec<_>>());
                    pad.feedback(7, &send);
                    assert!(recv.try_recv().is_err());
                },
                enabled,
            );
        }
    }

    #[test]
    fn windows_gamepad_options_use_the_same_list_for_configuration() {
        assert_eq!(Settings::available_modes(false, false), "none");
        assert_eq!(Settings::available_modes(true, false), "auto,x360,ds4");
        assert_eq!(Settings::available_modes(false, true), "auto,ds5");
        assert_eq!(Settings::available_modes(true, true), "auto,x360,ds4,ds5");
        assert_eq!(SUPPORTED_MODELS.map(|(name, _)| name), ["auto", "x360", "ds4", "ds5"]);
        for (name, expected) in SUPPORTED_MODELS {
            assert!(Settings::read(&format!("gamepad={name}")).model == expected);
        }
        for config in ["", "gamepad=X360", "gamepad=invalid"] {
            assert!(Settings::read(config).model == Model::Auto);
        }
    }

    #[link(name = "xinput")]
    unsafe extern "system" {
        fn XInputGetState(slot: u32, state: *mut XInputState) -> u32;
        fn XInputSetState(slot: u32, motors: *const [u16; 2]) -> u32;
    }
    #[repr(C)]
    #[derive(Default)]
    struct XInputState {
        sequence: u32,
        buttons: u16,
        triggers: [u8; 2],
        axes: [i16; 4],
    }
    fn state(slot: u32) -> Option<XInputState> {
        let mut state = XInputState::default();
        (unsafe { XInputGetState(slot, &mut state) } == 0).then_some(state)
    }
    fn until<T>(mut ready: impl FnMut() -> Option<T>) -> T {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(result) = ready() {
                return result;
            }
            assert!(
                Instant::now() < deadline,
                "Windows gamepad did not reach expected state"
            );
            thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    #[ignore = "requires the installed ViGEmBus driver and a free Windows XInput slot"]
    fn vi_gem_roundtrip_and_session_cleanup() {
        let free: Vec<_> = (0..4).filter(|&slot| state(slot).is_none()).collect();
        assert!(!free.is_empty());
        let mut gamepads = Gamepads::new(Settings::default());
        let input = State {
            buttons: 0x1000,
            triggers: [31, 97],
            sticks: [12345, -2345, 9, -125],
        };
        gamepads.dispatch(3, Event::State(input));
        let slot = until(|| {
            free.iter().copied().find(|&slot| {
                state(slot).is_some_and(|v| {
                    v.buttons == 0x1000 && v.triggers == input.triggers && v.axes == input.sticks
                })
            })
        });
        gamepads.dispatch(
            3,
            Event::Arrive {
                kind: 2,
                capabilities: 0x38,
            },
        );
        assert_eq!(unsafe { XInputSetState(slot, &[0x6a00, 0x3900]) }, 0);
        let _: () = until(|| match gamepads.feedback() {
            Some(Feedback::Rumble {
                index: 3,
                motors: [0x6a, 0x39],
            }) => Some(()),
            _ => None,
        });
        assert_eq!(unsafe { XInputSetState(slot, &[0, 0]) }, 0);
        let _: () = until(|| match gamepads.feedback() {
            Some(Feedback::Rumble {
                index: 3,
                motors: [0, 0],
            }) => Some(()),
            _ => None,
        });
        gamepads.dispatch(3, Event::Remove);
        until(|| state(slot).is_none().then_some(()));

        gamepads.dispatch(
            5,
            Event::Arrive {
                kind: 2,
                capabilities: 0x38,
            },
        );
        for expected in [1, 2] {
            let _: () = until(|| match gamepads.feedback() {
                Some(Feedback::Motion { index: 5, kind }) if kind == expected => Some(()),
                _ => None,
            });
        }
        gamepads.dispatch(
            5,
            Event::Touch {
                kind: 1,
                id: 7,
                xy: [0.35, 0.9],
            },
        );
        gamepads.dispatch(
            5,
            Event::Motion {
                kind: 2,
                axes: [35., -26., 45.],
            },
        );
        gamepads.dispatch(
            5,
            Event::Battery {
                kind: 3,
                percentage: 70,
            },
        );
        gamepads.dispatch(3, Event::State(input));
        let slot = until(|| {
            free.iter()
                .copied()
                .find(|&slot| state(slot).is_some_and(|v| v.axes == input.sticks))
        });
        drop(gamepads);
        until(|| state(slot).is_none().then_some(()));
    }
}

#[derive(Clone, Copy, Default)]
struct Arrival {
    announced: bool,
    kind: u8,
    capabilities: u16,
}

impl Arrival {
    fn dualsense(self) -> bool {
        self.kind == 2 && self.capabilities & (0x0200 | 0x0400) != 0
    }

    fn prefers_usb(self, settings: Settings) -> bool {
        settings.model == Model::Auto && self.dualsense()
    }

    fn observe(&mut self, event: Event) -> bool {
        match event {
            Event::Arrive { kind, capabilities } => {
                *self = Self {
                    kind,
                    capabilities,
                    announced: true,
                };
                true
            }
            Event::State(_) => true,
            Event::Remove => {
                *self = Self::default();
                false
            }
            _ => false,
        }
    }
}

fn release_vigem(pads: &mut [Option<Pad>]) {
    for slot in pads {
        if slot.as_ref().is_some_and(|pad| !matches!(pad.device, Device::DualSense(_))) {
            *slot = None;
        }
    }
}

fn run(
    settings: Settings,
    queue: Arc<InputQueue>,
    output: mpsc::Sender<Feedback>,
    stop: Arc<AtomicBool>,
) {
    let mut pads: [Option<Pad>; MAX_PADS] = std::array::from_fn(|_| None);
    let mut arrivals = [Arrival::default(); MAX_PADS];
    let mut connection = None;
    let mut failed_until = [None; MAX_PADS];
    while !stop.load(Ordering::Acquire) {
        match queue.next(&stop) {
            Some((index, Event::Remove)) => {
                failed_until[index] = None;
                pads[index].take();
                arrivals[index].observe(Event::Remove);
            }
            Some((index, event)) => {
                let arrival = &mut arrivals[index];
                let first_arrival = !arrival.announced && matches!(event, Event::Arrive { .. });
                let attach = arrival.observe(event);
                // A state packet may provision a legacy pad before full arrival metadata.
                // Keep it usable if the preferred native device cannot be attached.
                if first_arrival && arrival.prefers_usb(settings) {
                    if let Some(pad) = pads[index].as_mut() {
                        if !matches!(pad.device, Device::DualSense(_))
                            && crate::usb_gamepad::available()
                        {
                            if let Ok(native) = crate::usb_gamepad::DualSense::open(index) {
                                let mut next = Pad::with_device(Device::DualSense(native));
                                next.state = pad.state;
                                next.send(settings, Instant::now());
                                *pad = next;
                            }
                        }
                    }
                }
                if let Some(pad) = pads[index].as_mut() {
                    if first_arrival && matches!(pad.device, Device::DualSense(_)) {
                        pad.arrival = *arrival;
                        pad.announce_motion(index as u16, &output);
                    }
                }
                let now = Instant::now();
                if attach && pads[index].is_none() && failed_until[index].is_none_or(|until| now >= until)
                {
                    match Pad::allocate(index, &mut connection, settings, *arrival) {
                        Ok(mut pad) => {
                            failed_until[index] = None;
                            pad.arrival = *arrival;
                            pad.send(settings, Instant::now());
                            pad.announce_motion(index as u16, &output);
                            pads[index] = Some(pad);
                        }
                        Err(error) => {
                            if matches!(
                                error.downcast_ref::<ClientError>(),
                                Some(ClientError::Bus(BusError::DeviceGone { .. }))
                            ) {
                                release_vigem(&mut pads);
                                connection.take();
                            }
                            // A driver/PnP fault is isolated from desktop, audio, and keyboard.
                            eprintln!("Opening Windows gamepad: {error}");
                            failed_until[index] = Some(Instant::now() + Duration::from_secs(1));
                        }
                    }
                }
                if let Some(pad) = &mut pads[index] {
                    pad.apply(event, settings);
                }
            }
            None => {}
        }
        let now = Instant::now();
        let mut reconnect = false;
        for (index, pad) in pads.iter_mut().enumerate() {
            if let Some(pad) = pad {
                pad.tick(settings, now);
                pad.feedback(index as u16, &output);
                reconnect |= pad.gone && !matches!(pad.device, Device::DualSense(_));
            }
        }
        for slot in &mut pads {
            if slot.as_ref().is_some_and(|pad| matches!(&pad.device, Device::DualSense(device) if pad.gone || !device.alive())) {
                *slot = None;
            }
        }
        if reconnect {
            release_vigem(&mut pads);
            connection.take();
        }
    }
}
