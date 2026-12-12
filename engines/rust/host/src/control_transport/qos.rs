#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Handshake {
    Starting,
    Probing(u8),
    Confirmed,
    Untagged,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Decision {
    Register,
    Keep,
    Remove,
}

impl Handshake {
    pub(super) fn before_verification(&mut self) -> Decision {
        match self {
            Self::Starting => {
                *self = Self::Probing(0);
                Decision::Register
            }
            Self::Probing(3) => {
                *self = Self::Untagged;
                Decision::Remove
            }
            _ => Decision::Keep,
        }
    }

    pub(super) fn sent(&mut self) {
        if let Self::Probing(transmissions) = self {
            *transmissions += 1;
        }
    }

    pub(super) fn accept(&mut self) {
        if *self != Self::Untagged {
            *self = Self::Confirmed;
        }
    }
}
