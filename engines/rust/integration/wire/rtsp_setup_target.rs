#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SetupChannel {
    Audio,
    Video,
    Control,
}

impl SetupChannel {
    pub fn from_target(target: &[u8]) -> Option<Self> {
        let separator = target.iter().position(|&byte| byte == b'=')?;
        match target[separator + 1..].split(|&byte| byte == b'/').next()? {
            b"audio" => Some(Self::Audio),
            b"video" => Some(Self::Video),
            b"control" => Some(Self::Control),
            _ => None,
        }
    }
}
