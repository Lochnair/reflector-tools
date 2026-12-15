use crate::{
    country::{Continent, Country},
    node::Target,
    registry::{Entry, Registry},
    tree::Source,
};
use std::{collections::BTreeSet, fmt::Write};

/// Which reflectors somebody wants, and how. Reads the parameters of
/// `/v1/pool`.
#[derive(Debug, Default)]
pub struct Query {
    /// A node matches if it is in any of these countries or continents.
    countries: Vec<Country>,
    continents: Vec<Continent>,
    anycast: Anycast,
    /// Empty filters let everything through.
    protocols: Vec<String>,
    families: Vec<u8>,
    sources: Vec<Source>,
    format: Format,
    instance: Option<String>,
}

#[derive(Clone, Copy, Debug, Default)]
enum Anycast {
    /// Wherever the other nodes have to be.
    #[default]
    Yes,
    No,
    Only,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Format {
    /// A pool file for unravel.
    #[default]
    Unravel,
    /// Entries for unravel's TOML configuration.
    Toml,
    /// Sections for unravel's configuration on OpenWrt.
    Uci,
    /// A reflector list for sqm-autorate.
    Csv,
    /// One address per line.
    Text,
}

pub struct List {
    pub content_type: &'static str,
    pub body: String,
}

impl Query {
    /// Reads decoded parameters. `caller` is the country `country=auto` means.
    pub fn parse(
        parameters: impl Iterator<Item = (String, String)>,
        caller: Option<&str>,
    ) -> Result<Self, String> {
        let mut query = Self::default();
        let mut seen = BTreeSet::new();
        for (name, value) in parameters {
            let values = || value.split(',').map(str::trim);
            match name.as_str() {
                "country" => {
                    query.countries = values()
                        .map(|code| match code {
                            "auto" => caller
                                .and_then(|code| Country::try_from(code.to_owned()).ok())
                                .ok_or("country=auto: can't tell which country you are in".into()),
                            _ => Country::try_from(code.to_ascii_uppercase())
                                .map_err(|_| unknown("country", code, "ISO codes or auto")),
                        })
                        .collect::<Result<_, String>>()?;
                }
                "continent" => {
                    query.continents = values()
                        .map(|code| {
                            Continent::from_code(&code.to_ascii_uppercase()).ok_or_else(|| {
                                unknown("continent", code, "AF, AN, AS, EU, NA, OC, SA")
                            })
                        })
                        .collect::<Result<_, _>>()?;
                }
                "anycast" => {
                    query.anycast = match value.as_str() {
                        "yes" => Anycast::Yes,
                        "no" => Anycast::No,
                        "only" => Anycast::Only,
                        _ => return Err(unknown("anycast", &value, "yes, no, only")),
                    }
                }
                "protocol" => {
                    let known = ["irtt", "icmp-timestamps", "icmp-echo"];
                    if let Some(other) = values().find(|value| !known.contains(value)) {
                        return Err(unknown("protocol", other, &known.join(", ")));
                    }
                    query.protocols = values().map(str::to_owned).collect();
                }
                "family" => {
                    query.families = values()
                        .map(|family| match family {
                            "4" => Ok(4),
                            "6" => Ok(6),
                            _ => Err(unknown("family", family, "4, 6")),
                        })
                        .collect::<Result<_, _>>()?;
                }
                "source" => {
                    query.sources = values()
                        .map(|source| match source {
                            "community" => Ok(Source::Community),
                            "public" => Ok(Source::Public),
                            _ => Err(unknown("source", source, "community, public")),
                        })
                        .collect::<Result<_, _>>()?;
                }
                "format" => {
                    query.format = match value.as_str() {
                        "unravel" => Format::Unravel,
                        "toml" => Format::Toml,
                        "uci" => Format::Uci,
                        "csv" => Format::Csv,
                        "text" => Format::Text,
                        _ => {
                            return Err(unknown("format", &value, "unravel, toml, uci, csv, text"));
                        }
                    }
                }
                "instance" => {
                    let valid = (1..=64).contains(&value.len())
                        && value.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
                    if !valid {
                        return Err(unknown("instance", &value, "letters, digits and _"));
                    }
                    query.instance = Some(value);
                }
                _ => return Err(format!("unknown parameter {name}")),
            }
            if !seen.insert(name.clone()) {
                return Err(format!("{name} is given twice, use commas instead"));
            }
        }
        if query.instance.is_some() && query.format != Format::Uci {
            return Err("instance only applies to format=uci".into());
        }
        if query.format.is_icmp_only() {
            if query.protocols.iter().any(|protocol| protocol == "irtt") {
                return Err("format=csv and format=text can't hold IRTT reflectors".into());
            }
            if query.protocols.is_empty() {
                query.protocols = vec!["icmp-timestamps".into(), "icmp-echo".into()];
            }
        }
        Ok(query)
    }

    /// The matching reflectors, or `None` if there aren't any.
    pub fn run(&self, registry: &Registry) -> Option<List> {
        let targets: Vec<_> = registry
            .nodes
            .iter()
            .filter(|node| self.wants(node))
            .flat_map(|node| node.endpoints.iter().map(move |e| (node, e)))
            .filter(|(_, e)| self.wants_target(&e.target))
            .map(|(node, e)| (node, &e.target))
            .collect();
        if targets.is_empty() {
            return None;
        }
        let (content_type, body) = match self.format {
            Format::Unravel => ("application/json", pool(&targets)),
            Format::Toml => ("text/plain; charset=utf-8", toml(&targets)),
            Format::Uci => {
                let instance = self.instance.as_deref().unwrap_or("wan");
                ("text/plain; charset=utf-8", uci(&targets, instance))
            }
            Format::Csv => ("text/csv; charset=utf-8", csv(&targets)),
            Format::Text => ("text/plain; charset=utf-8", text(&targets)),
        };
        Some(List { content_type, body })
    }

    fn wants(&self, node: &Entry) -> bool {
        let anywhere = self.countries.is_empty() && self.continents.is_empty();
        let location = if node.about.anycast {
            !matches!(self.anycast, Anycast::No)
        } else if matches!(self.anycast, Anycast::Only) {
            false
        } else {
            anywhere
                || (node.about.country.as_ref()).is_some_and(|c| self.countries.contains(c))
                || (node.continent).is_some_and(|c| self.continents.contains(&c))
        };
        location && (self.sources.is_empty() || self.sources.contains(&node.source))
    }

    fn wants_target(&self, target: &Target) -> bool {
        let family = if target.ip().is_ipv4() { 4 } else { 6 };
        (self.protocols.is_empty() || self.protocols.iter().any(|p| p == target.protocol()))
            && (self.families.is_empty() || self.families.contains(&family))
    }
}

impl Format {
    /// These hold bare addresses, which is no use for IRTT.
    fn is_icmp_only(self) -> bool {
        matches!(self, Self::Csv | Self::Text)
    }
}

fn unknown(parameter: &str, value: &str, expected: &str) -> String {
    format!("unknown {parameter} {value:?}, expected {expected}")
}

type Targets<'a> = [(&'a Entry, &'a Target)];

fn pool(targets: &Targets) -> String {
    let targets: Vec<_> = targets.iter().map(|(_, target)| target).collect();
    serde_json::to_string_pretty(&targets).expect("targets are plain data") + "\n"
}

fn toml(targets: &Targets) -> String {
    let mut out = String::new();
    each_node(targets, &mut out, |out, target| {
        let (protocol, endpoint) = (target.protocol(), target.endpoint());
        let _ = writeln!(out, "[[reflectors.entries]]");
        let _ = writeln!(out, "protocol = \"{protocol}\"\nendpoint = \"{endpoint}\"");
        if let Some(key) = target.authentication() {
            // Keys are printable, for which JSON and TOML escape alike.
            let key = serde_json::Value::from(key);
            let _ = writeln!(out, "authentication = {key}");
        }
    });
    out
}

fn uci(targets: &Targets, instance: &str) -> String {
    let mut out = String::new();
    each_node(targets, &mut out, |out, target| {
        let (protocol, endpoint) = (target.protocol(), target.endpoint());
        let _ = writeln!(out, "config reflector");
        let _ = writeln!(out, "    option instance '{instance}'");
        let _ = writeln!(out, "    option protocol '{protocol}'");
        let _ = writeln!(out, "    option endpoint '{endpoint}'");
        if let Some(key) = target.authentication() {
            let key = key.replace('\'', r"'\''");
            let _ = writeln!(out, "    option authentication '{key}'");
        }
    });
    out
}

/// Writes every target after a blank line, with a comment where a node starts.
fn each_node(targets: &Targets, out: &mut String, write: impl Fn(&mut String, &Target)) {
    let mut previous = None;
    for (node, target) in targets {
        if !out.is_empty() {
            out.push('\n');
        }
        if previous != Some(&node.id) {
            let _ = writeln!(out, "# {}", node.id);
            previous = Some(&node.id);
        }
        write(out, target);
    }
}

fn csv(targets: &Targets) -> String {
    let mut out = "reflector_ip,ip_version,description\n".to_owned();
    for (node, target) in unique_addresses(targets) {
        let version = if target.ip().is_ipv4() { 4 } else { 6 };
        let _ = writeln!(out, "{},{version},{}", target.ip(), node.id);
    }
    out
}

fn text(targets: &Targets) -> String {
    let mut out = String::new();
    for (_, target) in unique_addresses(targets) {
        let _ = writeln!(out, "{}", target.ip());
    }
    out
}

fn unique_addresses<'a>(
    targets: &'a Targets<'a>,
) -> impl Iterator<Item = &'a (&'a Entry, &'a Target)> {
    let mut seen = BTreeSet::new();
    targets
        .iter()
        .filter(move |(_, target)| seen.insert(target.ip()))
}
