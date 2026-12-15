use crate::{
    country::Continent,
    node::{About, Node, Target},
    tree::{NodeId, Source},
};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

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

/// What the prober last saw. It is a single vantage point, so this is only
/// information: an endpoint it can't reach may work fine for others.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Health {
    pub last_success: Option<Timestamp>,
    /// The first failure since the last success.
    pub down_since: Option<Timestamp>,
    /// Median round trip at the last success.
    pub rtt_ms: Option<f64>,
}

impl Health {
    pub fn never_probed(&self) -> bool {
        self.last_success.is_none() && self.down_since.is_none()
    }

    pub fn succeed(&mut self, rtt_ms: f64, now: Timestamp) {
        *self = Self {
            last_success: Some(now),
            down_since: None,
            rtt_ms: Some(rtt_ms),
        };
    }

    pub fn fail(&mut self, now: Timestamp) {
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
