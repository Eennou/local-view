use std::fmt;

// Cargo supplies the numeric components separately. Fail the build on overflow.
const fn component(value: &str) -> u16 {
    match u16::from_str_radix(value, 10) {
        Ok(n) => n,
        Err(_) => panic!("Protocol version components must fit in u16"),
    }
}

pub const VERSION: Version = Version {
    major: component(env!("CARGO_PKG_VERSION_MAJOR")),
    minor: component(env!("CARGO_PKG_VERSION_MINOR")),
    patch: component(env!("CARGO_PKG_VERSION_PATCH")),
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Version {
    major: u16,
    minor: u16,
    patch: u16,
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

impl Version {
    pub const LEN: usize = 6;

    pub fn encode(self) -> [u8; Self::LEN] {
        let [a, b] = self.major.to_be_bytes();
        let [c, d] = self.minor.to_be_bytes();
        let [e, f] = self.patch.to_be_bytes();
        [a, b, c, d, e, f]
    }

    pub fn decode([a, b, c, d, e, f]: [u8; Self::LEN]) -> Self {
        Self {
            major: u16::from_be_bytes([a, b]),
            minor: u16::from_be_bytes([c, d]),
            patch: u16::from_be_bytes([e, f]),
        }
    }

    pub fn negotiate(self, peer: Self) -> Option<Protocol> {
        (self.major == peer.major).then_some(Protocol {
            peer,
            minor: self.minor.min(peer.minor),
        })
    }
}

#[derive(Debug, Eq, PartialEq)]
pub struct Protocol {
    pub peer: Version,
    minor: u16,
}

impl Protocol {
    pub fn supports(&self, feature: Feature) -> bool {
        self.minor >= feature.since
    }
}

// Register each optional wire feature with its first supported minor.
pub struct Feature {
    since: u16,
}

impl Feature {
    pub const AUDIO: Self = Self { since: 0 };
}

#[test]
fn version_components_are_big_endian() {
    let bytes = [1, 2, 3, 4, 5, 6];
    let version = Version::decode(bytes);
    assert_eq!(version.to_string(), "258.772.1286");
    assert_eq!(version.encode(), bytes);
}

#[test]
fn common_minor_limits_features_in_both_directions() {
    let v = |major, minor, patch| Version {
        major,
        minor,
        patch,
    };
    assert!(v(1, 0, 0).negotiate(v(2, 0, 0)).is_none());
    for (a, b) in [(v(1, 2, 0), v(1, 4, 0)), (v(1, 2, 42), v(1, 2, 0))] {
        for protocol in [a.negotiate(b).unwrap(), b.negotiate(a).unwrap()] {
            assert!(protocol.supports(Feature::AUDIO));
            assert!(protocol.supports(Feature { since: 2 }));
            assert!(!protocol.supports(Feature { since: 3 }));
        }
    }
}
