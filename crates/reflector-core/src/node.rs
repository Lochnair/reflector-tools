use crate::country::Country;
use serde::{Deserialize, Deserializer, Serialize, de::Error};
use std::{
    fmt,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
};

const MAX_ENDPOINTS: usize = 8;
const MAX_NAME_CHARS: usize = 64;
const MAX_KEY_CHARS: usize = 128;

/// A measurement target. Serializes as an entry of unravel's reflector pools.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(
    tag = "protocol",
    rename_all = "kebab-case",
    deny_unknown_fields,
    expecting = "an endpoint with a protocol"
)]
pub enum Target {
    Irtt {
        #[serde(deserialize_with = "literal")]
        endpoint: SocketAddr,
        /// HMAC key as literal text. Public, like the rest of the registry.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        authentication: Option<String>,
    },
    IcmpTimestamps {
        endpoint: Ipv4Addr,
    },
    IcmpEcho {
        endpoint: Ipv4Addr,
    },
}

impl Target {
    pub fn ip(&self) -> IpAddr {
        match self {
            Self::Irtt { endpoint, .. } => endpoint.ip(),
            Self::IcmpTimestamps { endpoint } | Self::IcmpEcho { endpoint } => (*endpoint).into(),
        }
    }

    pub fn protocol(&self) -> &'static str {
        match self {
            Self::Irtt { .. } => "irtt",
            Self::IcmpTimestamps { .. } => "icmp-timestamps",
            Self::IcmpEcho { .. } => "icmp-echo",
        }
    }

    pub fn authentication(&self) -> Option<&str> {
        match self {
            Self::Irtt { authentication, .. } => authentication.as_deref(),
            _ => None,
        }
    }

    /// The address, or `address:port` for IRTT.
    pub fn endpoint(&self) -> String {
        match self {
            Self::Irtt { endpoint, .. } => endpoint.to_string(),
            _ => self.ip().to_string(),
        }
    }

    fn problem(&self) -> Option<String> {
        let ip = self.ip();
        if !is_public(ip) {
            return Some(format!("{ip} isn't a public address"));
        }
        let Self::Irtt {
            endpoint,
            authentication,
        } = self
        else {
            return None;
        };
        if endpoint.port() == 0 {
            return Some(format!("{endpoint} has no usable port"));
        }
        if let SocketAddr::V6(v6) = endpoint
            && v6.scope_id() != 0
        {
            return Some(format!(
                "{endpoint} has a zone, which only means something locally"
            ));
        }
        let key = authentication.as_ref()?;
        let valid = !key.trim().is_empty()
            && key.chars().count() <= MAX_KEY_CHARS
            && !key.chars().any(char::is_control);
        (!valid).then(|| {
            format!("authentication must be 1 to {MAX_KEY_CHARS} printable characters, or left out")
        })
    }
}

fn literal<'de, D: Deserializer<'de>>(deserializer: D) -> Result<SocketAddr, D::Error> {
    String::deserialize(deserializer)?.parse().map_err(|_| {
        D::Error::custom("endpoint must be ADDRESS:PORT or [IPV6]:PORT; hostnames aren't accepted")
    })
}

/// `irtt 192.0.2.1:2112`
impl fmt::Display for Target {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}", self.protocol(), self.endpoint())
    }
}

/// One node file.
#[derive(Clone, Debug)]
pub struct Node {
    pub about: About,
    pub endpoints: Vec<Target>,
}

/// A node without its endpoints.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct About {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Absent exactly when the node is anycast.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub country: Option<Country>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub city: Option<String>,
    #[serde(default)]
    pub anycast: bool,
}

/// The file as written. Serde can't reject unknown fields through a flattened
/// [`About`], so this lists its fields again.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    name: Option<String>,
    country: Option<Country>,
    city: Option<String>,
    #[serde(default)]
    anycast: bool,
    endpoints: Vec<Target>,
}

impl Node {
    /// Parses and validates a node file. The error lists every problem found.
    pub fn parse(text: &str) -> Result<Self, String> {
        let file: File = toml::from_str(text).map_err(|error| error.to_string())?;
        let node = Self {
            about: About {
                name: file.name,
                country: file.country,
                city: file.city,
                anycast: file.anycast,
            },
            endpoints: file.endpoints,
        };
        let problems = node.problems();
        if problems.is_empty() {
            Ok(node)
        } else {
            Err(problems.join("\n"))
        }
    }

    fn problems(&self) -> Vec<String> {
        let About {
            name,
            country,
            city,
            anycast,
        } = &self.about;
        let mut problems = Vec::new();
        for (field, value) in [("name", name), ("city", city)] {
            if value.as_deref().is_some_and(|text| !is_plain(text)) {
                problems.push(format!(
                    "{field} must be 1 to {MAX_NAME_CHARS} letters, digits, spaces or simple \
                     punctuation"
                ));
            }
        }
        match (anycast, country) {
            (false, None) => {
                problems.push("country is required, unless the node is anycast".to_owned());
            }
            (true, Some(_)) => problems.push("an anycast node has no country".to_owned()),
            _ => {}
        }
        if *anycast && city.is_some() {
            problems.push("an anycast node has no city".to_owned());
        }
        if !(1..=MAX_ENDPOINTS).contains(&self.endpoints.len()) {
            problems.push(format!("a node needs 1 to {MAX_ENDPOINTS} endpoints"));
        }
        problems.extend(self.endpoints.iter().filter_map(Target::problem));
        problems
    }
}

/// Keeps markup and control characters out of everything that shows names.
fn is_plain(text: &str) -> bool {
    text.chars().count() <= MAX_NAME_CHARS
        && text.starts_with(char::is_alphanumeric)
        && text
            .chars()
            .all(|c| c.is_alphanumeric() || " .,'()/-".contains(c))
}

/// Whether an address can be one host on the public internet.
fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => !is_reserved_v4(ip),
        // Only 2000::/3 is global unicast, minus the special blocks in it.
        IpAddr::V6(ip) => ip.segments()[0] & 0xe000 == 0x2000 && !is_reserved_v6(ip),
    }
}

fn is_reserved_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_documentation()
        || a == 0
        || a >= 224
        || (a == 100 && b & 0xc0 == 64)
        || (a == 192 && b == 0 && c == 0)
        || (a == 192 && b == 88 && c == 99)
        || (a == 198 && b & 0xfe == 18)
}

fn is_reserved_v6(ip: Ipv6Addr) -> bool {
    let [a, b, ..] = ip.segments();
    // IETF protocol assignments with Teredo, documentation (both), and 6to4.
    (a == 0x2001 && b < 0x200)
        || (a == 0x2001 && b == 0xdb8)
        || a == 0x2002
        || (a == 0x3fff && b < 0x1000)
}
