use crate::{
    icmp::{self, Kind},
    irtt,
};
use futures_util::{StreamExt, future::join_all, stream};
use reflector_core::node::Target;
use std::{collections::HashMap, fmt, net::IpAddr, time::Duration};
use tokio::{net::TcpStream, time::timeout};

const IRTT_PROBES: usize = 30;
const ICMP_PROBES: u16 = 10;
const CONCURRENCY: usize = 10;

pub struct Outcome {
    pub ok: bool,
    /// Median round trip of the answered probes.
    pub rtt_ms: Option<f64>,
    pub detail: String,
}

impl Outcome {
    fn failed(detail: String) -> Self {
        Self {
            ok: false,
            rtt_ms: None,
            detail,
        }
    }

    /// Judges loss alone: at most one probe in ten.
    fn from_rtts(mut rtts: Vec<Duration>, sent: usize) -> Self {
        if rtts.is_empty() {
            return Self::failed("no reply".to_owned());
        }
        rtts.sort_unstable();
        let median = rtts[rtts.len() / 2].as_secs_f64() * 1000.0;
        Self {
            ok: (sent - rtts.len()) * 10 <= sent,
            rtt_ms: Some((median * 10.0).round() / 10.0),
            detail: format!("{}/{sent} replies", rtts.len()),
        }
    }

    /// Fails an outcome that looked fine so far.
    fn reject_if(mut self, rejected: bool, reason: &str) -> Self {
        if self.ok && rejected {
            self.ok = false;
            reason.clone_into(&mut self.detail);
        }
        self
    }
}

/// Probes every target, in order. `None` means this host can't judge it now.
pub async fn probe_all(targets: &[&Target]) -> Vec<Option<Outcome>> {
    let mut usable = HashMap::new();
    for target in targets {
        let ability = Ability::needed_for(target);
        if let std::collections::hash_map::Entry::Vacant(entry) = usable.entry(ability) {
            let works = ability.works().await;
            if !works {
                eprintln!("{ability} doesn't work from here, skipping endpoints that need it");
            }
            entry.insert(works);
        }
    }
    stream::iter(targets)
        .map(async |target| {
            if usable[&Ability::needed_for(target)] {
                Some(probe(target).await)
            } else {
                None
            }
        })
        .buffered(CONCURRENCY)
        .collect()
        .await
}

async fn probe(target: &Target) -> Outcome {
    match target {
        Target::Irtt {
            endpoint,
            authentication,
        } => match irtt::measure(*endpoint, authentication.as_deref(), IRTT_PROBES).await {
            Err(error) => Outcome::failed(format!("no session: {error}")),
            Ok(session) if session.closed_by_server => Outcome::failed(format!(
                "the server ended the session after {} probes",
                session.sent
            )),
            Ok(session) => {
                let one_sided = session.one_way < session.rtts.len();
                Outcome::from_rtts(session.rtts, session.sent)
                    .reject_if(one_sided, "the server doesn't send both timestamps")
            }
        },
        Target::IcmpEcho { endpoint } => ping(*endpoint, Kind::Echo).await,
        Target::IcmpTimestamps { endpoint } => ping(*endpoint, Kind::Timestamps).await,
    }
}

async fn ping(peer: std::net::Ipv4Addr, kind: Kind) -> Outcome {
    match icmp::ping(peer, kind, ICMP_PROBES).await {
        Err(error) => Outcome::failed(error.to_string()),
        Ok(replies) => {
            let nonsense = kind == Kind::Timestamps && !icmp::follow_a_clock(&replies);
            let rtts = replies.iter().map(|reply| reply.rtt).collect();
            Outcome::from_rtts(rtts, ICMP_PROBES.into())
                .reject_if(nonsense, "answers, but its timestamps don't follow a clock")
        }
    }
}

/// What this host has to be able to do before it can judge a target. Without
/// checking, an outage or firewall here would look like every reflector failing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Ability {
    Ipv4,
    Ipv6,
    Echo,
    Timestamps,
}

impl Ability {
    fn needed_for(target: &Target) -> Self {
        match target {
            Target::Irtt { endpoint, .. } if endpoint.is_ipv6() => Self::Ipv6,
            Target::Irtt { .. } => Self::Ipv4,
            Target::IcmpEcho { .. } => Self::Echo,
            Target::IcmpTimestamps { .. } => Self::Timestamps,
        }
    }

    /// Whether at least two of three well-known hosts answer.
    async fn works(self) -> bool {
        let answers = match self {
            Self::Ipv4 => connect(["1.1.1.1", "8.8.8.8", "9.9.9.9"]).await,
            Self::Ipv6 => {
                connect([
                    "2606:4700:4700::1111",
                    "2001:4860:4860::8888",
                    "2620:fe::fe",
                ])
                .await
            }
            Self::Echo => answer(["1.1.1.1", "8.8.8.8", "9.9.9.9"], Kind::Echo).await,
            Self::Timestamps => {
                answer(
                    ["9.9.9.9", "94.140.14.14", "185.228.168.9"],
                    Kind::Timestamps,
                )
                .await
            }
        };
        answers.into_iter().filter(|answered| *answered).count() >= 2
    }
}

impl fmt::Display for Ability {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Ipv4 => "IPv4",
            Self::Ipv6 => "IPv6",
            Self::Echo => "ICMP echo",
            Self::Timestamps => "ICMP timestamps",
        })
    }
}

async fn connect(hosts: [&str; 3]) -> Vec<bool> {
    join_all(hosts.map(async |host| {
        let ip: IpAddr = host.parse().expect("a literal address");
        let connecting = TcpStream::connect((ip, 443));
        matches!(timeout(Duration::from_secs(3), connecting).await, Ok(Ok(_)))
    }))
    .await
}

async fn answer(hosts: [&str; 3], kind: Kind) -> Vec<bool> {
    join_all(hosts.map(async |host| {
        let peer = host.parse().expect("a literal address");
        match icmp::ping(peer, kind, 3).await {
            Ok(replies) => !replies.is_empty(),
            Err(error) => {
                eprintln!("pinging {host}: {error}");
                false
            }
        }
    }))
    .await
}
