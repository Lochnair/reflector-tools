use crate::{
    country::Continent,
    node::{About, Node, Target},
    tree::{NodeId, Source},
};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

const HIDE_AFTER_FAILURES: u32 = 3;
const RELIST_AFTER_SUCCESSES: u32 = 2;

/// `registry.json`: what the site serves, and the prober's only state.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Registry {
    /// The registry commit the nodes come from.
    pub commit: String,
    /// When every endpoint was last probed.
    pub checked_at: Timestamp,
    pub nodes: Vec<Entry>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Entry {
    pub id: NodeId,
    pub source: Source,
    #[serde(flatten)]
    pub about: About,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continent: Option<Continent>,
    pub endpoints: Vec<Endpoint>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Endpoint {
    pub target: Target,
    pub health: Health,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Health {
    /// Whether generated lists include the endpoint.
    pub listed: bool,
    /// Length of the current streak. At most one of the two is above 0.
    pub successes: u32,
    pub failures: u32,
    pub last_success: Option<Timestamp>,
    pub down_since: Option<Timestamp>,
    /// Median round trip at the last success, seen from the prober.
    pub rtt_ms: Option<f64>,
}

impl Health {
    pub fn never_probed(&self) -> bool {
        self.successes == 0 && self.failures == 0
    }

    /// Records a good probe. The first one ever lists the endpoint at once; one
    /// that was hidden has to prove itself again.
    pub fn succeed(&mut self, rtt_ms: f64, now: Timestamp) {
        self.successes = self.successes.saturating_add(1);
        self.listed |= self.last_success.is_none() || self.successes >= RELIST_AFTER_SUCCESSES;
        self.failures = 0;
        self.last_success = Some(now);
        self.down_since = None;
        self.rtt_ms = Some(rtt_ms);
    }

    pub fn fail(&mut self, now: Timestamp) {
        self.failures = self.failures.saturating_add(1);
        self.listed &= self.failures < HIDE_AFTER_FAILURES;
        self.successes = 0;
        self.down_since.get_or_insert(now);
    }
}

/// The nodes as registry entries, keeping the health of endpoints that were
/// already in `previous`.
pub fn entries(nodes: BTreeMap<NodeId, Node>, previous: Option<Registry>) -> Vec<Entry> {
    let mut known: HashMap<NodeId, HashMap<Target, Health>> = previous
        .map(|registry| registry.nodes)
        .unwrap_or_default()
        .into_iter()
        .map(|Entry { id, endpoints, .. }| {
            let health = endpoints.into_iter().map(|e| (e.target, e.health));
            (id, health.collect())
        })
        .collect();
    nodes
        .into_iter()
        .map(|(id, Node { about, endpoints })| {
            let mut known = known.remove(&id).unwrap_or_default();
            Entry {
                source: id.source(),
                continent: about.country.as_ref().map(|country| country.continent()),
                endpoints: endpoints
                    .into_iter()
                    .map(|target| Endpoint {
                        health: known.remove(&target).unwrap_or_default(),
                        target,
                    })
                    .collect(),
                about,
                id,
            }
        })
        .collect()
}
