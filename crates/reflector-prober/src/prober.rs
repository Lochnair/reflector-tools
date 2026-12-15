use crate::{
    github::{CheckRun, Files, GitHub, PullRequest},
    probe::{Outcome, probe_all},
    store::Store,
};
use anyhow::Context;
use jiff::{SignedDuration, Timestamp};
use reflector_core::{
    node::Target,
    registry::{self, Entry, Registry},
    tree::{self, NodeId},
};
use std::{
    collections::{BTreeMap, HashMap},
    fmt::Write,
    time::{Duration, Instant},
};

const BRANCH: &str = "master";
const FULL_CHECK_EVERY: SignedDuration = SignedDuration::from_hours(1);
const RETRY_FAILED_EVERY: SignedDuration = SignedDuration::from_mins(30);
const MAX_ATTEMPTS: usize = 48;
/// Keeps anybody from using pull requests to make this host probe nonstop.
const AUTHOR_COOLDOWN: Duration = Duration::from_secs(10 * 60);
const ISSUE_AFTER: SignedDuration = SignedDuration::from_hours(14 * 24);
const ISSUE_LABEL: &str = "down";
const ISSUE_TITLE: &str = "Reflector down: ";

pub struct Prober {
    github: GitHub,
    store: Store,
    maintainers: Vec<String>,
    last_probed: HashMap<String, Instant>,
}

impl Prober {
    pub fn new(github: GitHub, store: Store, maintainers: Vec<String>) -> Self {
        Self {
            github,
            store,
            maintainers,
            last_probed: HashMap::new(),
        }
    }

    /// One round of everything that is due. Problems are logged, not returned:
    /// a broken pull request mustn't hold up the registry, nor the reverse.
    pub async fn tick(&mut self) {
        if let Err(error) = self.update_registry().await {
            eprintln!("updating the registry: {error:#}");
        }
        match self.github.open_pull_requests().await {
            Ok(pull_requests) => {
                for pr in pull_requests {
                    if let Err(error) = self.check(&pr).await {
                        eprintln!("checking #{}: {error:#}", pr.number);
                    }
                }
            }
            Err(error) => eprintln!("listing pull requests: {error:#}"),
        }
    }

    async fn check(&mut self, pr: &PullRequest) -> anyhow::Result<()> {
        let sha = &pr.head.sha;
        let author = pr.user.login.to_lowercase();
        let maintainer = self.maintainers.contains(&author);
        if !is_due(&self.github.verdicts(sha).await?) {
            return Ok(());
        }
        let cooling_down = self
            .last_probed
            .get(&author)
            .is_some_and(|last| last.elapsed() < AUTHOR_COOLDOWN);
        if cooling_down && !maintainer {
            return Ok(());
        }

        let targets = match self.changed_targets(pr, maintainer).await? {
            Ok(targets) => targets,
            Err(problems) => {
                let summary = format!("```\n{}\n```", problems.replace('`', "'"));
                return self
                    .github
                    .report(sha, false, "Invalid nodes", &summary)
                    .await;
            }
        };
        if targets.is_empty() {
            let summary = "No nodes were added or changed.";
            return self
                .github
                .report(sha, true, "Nothing to probe", summary)
                .await;
        }
        self.last_probed.insert(author, Instant::now());
        let outcomes =
            probe_all(&targets.iter().map(|(_, target)| target).collect::<Vec<_>>()).await;
        let Some(outcomes) = outcomes.into_iter().collect::<Option<Vec<_>>>() else {
            return Ok(()); // This host has trouble, so there's no verdict yet.
        };
        let (title, summary) = summarize(&targets, &outcomes);
        println!("#{} {}: {title}", pr.number, &sha[..7]);
        let ok = outcomes.iter().all(|outcome| outcome.ok);
        self.github.report(sha, ok, &title, &summary).await
    }

    /// Every target of every node a pull request adds or changes, or what is
    /// wrong with the pull request.
    async fn changed_targets(
        &mut self,
        pr: &PullRequest,
        maintainer: bool,
    ) -> anyhow::Result<Result<Vec<(NodeId, Target)>, String>> {
        let head = &pr.head.sha;
        let base = self.github.merge_base(BRANCH, head).await?;
        let before = self.github.files(&base).await?;
        let after = self.github.files(head).await?;
        let added = after
            .iter()
            .filter(|(path, file)| before.get(*path) != Some(file));
        let removed = before.keys().filter(|path| !after.contains_key(*path));
        let changed: Files = added
            .map(|(path, file)| (path.clone(), file.clone()))
            .collect();
        let removed: Vec<_> = removed.collect();

        if !maintainer {
            let paths: Vec<_> = changed
                .keys()
                .chain(removed.iter().copied())
                .map(String::as_str)
                .collect();
            if let Err(problem) = tree::check_author(&pr.user.login, paths.into_iter()) {
                return Ok(Err(problem));
            }
        }
        if changed.is_empty() {
            return Ok(Ok(Vec::new()));
        }

        // Validate what master would look like, to catch duplicates.
        let mut merged = self.github.files(BRANCH).await?;
        merged.retain(|path, _| !removed.contains(&path));
        merged.extend(changed.clone());
        let contents = match self.github.read(&merged).await? {
            Ok(contents) => contents,
            Err(problem) => return Ok(Err(problem)),
        };
        let (mut nodes, problems) = tree::parse(as_strs(&contents));
        if !problems.is_empty() {
            return Ok(Err(problems.join("\n")));
        }
        let targets = changed
            .keys()
            .filter_map(|path| nodes.remove_entry(&NodeId::from_path(path).ok()?))
            .flat_map(|(id, node)| node.endpoints.into_iter().map(move |t| (id.clone(), t)))
            .collect();
        Ok(Ok(targets))
    }

    /// Probes everything hourly, and new endpoints as soon as they are merged.
    async fn update_registry(&mut self) -> anyhow::Result<()> {
        let previous = self.store.load().await.context("loading registry.json")?;
        let commit = self.github.head(BRANCH).await?;
        let now = Timestamp::now();
        let last_full = previous.as_ref().map(|registry| registry.checked_at);
        let everything = last_full.is_none_or(|at| now.duration_since(at) >= FULL_CHECK_EVERY);
        if !everything && previous.as_ref().is_some_and(|r| r.commit == commit) {
            return Ok(());
        }

        let files = self.github.files(&commit).await?;
        let contents = self
            .github
            .read(&files)
            .await?
            .map_err(anyhow::Error::msg)?;
        let (nodes, problems) = tree::parse(as_strs(&contents));
        for problem in problems {
            eprintln!("{BRANCH}: {problem}");
        }
        let mut nodes = registry::entries(nodes, previous);
        let mut due: Vec<_> = nodes
            .iter_mut()
            .flat_map(|node| &mut node.endpoints)
            .filter(|endpoint| everything || endpoint.health.never_probed())
            .collect();
        let outcomes = probe_all(&due.iter().map(|e| &e.target).collect::<Vec<_>>()).await;
        let now = Timestamp::now();
        for (endpoint, outcome) in due.iter_mut().zip(outcomes) {
            match outcome {
                Some(Outcome {
                    ok: true,
                    rtt_ms: Some(rtt_ms),
                    ..
                }) => {
                    endpoint.health.succeed(rtt_ms, now);
                }
                Some(_) => endpoint.health.fail(now),
                None => {}
            }
        }
        let probed = due.len();

        let registry = Registry {
            commit,
            checked_at: if everything {
                now
            } else {
                last_full.unwrap_or(now)
            },
            nodes,
        };
        self.store
            .save(&registry)
            .await
            .context("saving registry.json")?;
        let endpoints = registry.nodes.iter().flat_map(|node| &node.endpoints);
        let listed = endpoints.filter(|endpoint| endpoint.health.listed).count();
        println!("probed {probed} endpoints, {listed} listed");
        if everything {
            self.update_issues(&registry.nodes, now)
                .await
                .context("updating issues")?;
        }
        Ok(())
    }

    /// Keeps one issue open per node with an endpoint down for two weeks.
    async fn update_issues(&mut self, nodes: &[Entry], now: Timestamp) -> anyhow::Result<()> {
        let mut open: BTreeMap<_, _> = self
            .github
            .open_issues(ISSUE_LABEL)
            .await?
            .into_iter()
            .filter(|issue| issue.title.starts_with(ISSUE_TITLE))
            .map(|issue| (issue.title, issue.number))
            .collect();
        for node in nodes {
            let title = format!("{ISSUE_TITLE}{}", node.id);
            let down: Vec<_> = node
                .endpoints
                .iter()
                .filter_map(|e| Some((&e.target, e.health.down_since?)))
                .collect();
            match open.remove(&title) {
                Some(number) if down.is_empty() => {
                    self.github
                        .close_issue(number, "Every endpoint answers again.")
                        .await?;
                }
                None if down
                    .iter()
                    .any(|(_, since)| now.duration_since(*since) >= ISSUE_AFTER) =>
                {
                    let body = issue_body(&node.id, &down);
                    self.github.open_issue(&title, &body, ISSUE_LABEL).await?;
                }
                _ => {}
            }
        }
        for number in open.into_values() {
            self.github
                .close_issue(number, "The node was removed.")
                .await?;
        }
        Ok(())
    }
}

/// GitHub keeps the state: a commit is due until it carries our verdict.
fn is_due(verdicts: &[CheckRun]) -> bool {
    let Some(latest) = verdicts.first() else {
        return true;
    };
    latest.conclusion.as_deref() != Some("success")
        && verdicts.len() < MAX_ATTEMPTS
        && latest
            .completed_at
            .is_none_or(|at| Timestamp::now().duration_since(at) > RETRY_FAILED_EVERY)
}

fn summarize(targets: &[(NodeId, Target)], outcomes: &[Outcome]) -> (String, String) {
    let mut summary = "| | Node | Protocol | Endpoint | RTT (ms) | Result |\n\
                       |---|---|---|---|---|---|\n"
        .to_owned();
    for ((id, target), Outcome { ok, rtt_ms, detail }) in targets.iter().zip(outcomes) {
        let mark = if *ok { "✅" } else { "❌" };
        let rtt = rtt_ms.map(|ms| ms.to_string()).unwrap_or_default();
        // Parts of this can come from the server being probed.
        let detail: String = detail
            .chars()
            .map(|c| {
                if c.is_control() || "`|<>@[]".contains(c) {
                    ' '
                } else {
                    c
                }
            })
            .take(200)
            .collect();
        let (protocol, endpoint) = (target.protocol(), target.endpoint());
        let _ = writeln!(
            summary,
            "| {mark} | {id} | {protocol} | `{endpoint}` | {rtt} | {detail} |"
        );
    }
    let (total, failed) = (outcomes.len(), outcomes.iter().filter(|o| !o.ok).count());
    if failed == 0 {
        return (format!("All {total} endpoints answered"), summary);
    }
    summary.push_str("\nFailed probes are retried every 30 minutes for a day, or when you push.\n");
    (format!("{failed} of {total} endpoints failed"), summary)
}

fn issue_body(id: &NodeId, down: &[(&Target, Timestamp)]) -> String {
    let mut body = match id.operator() {
        Some(operator) => format!("@{operator}: these"),
        None => "These".to_owned(),
    };
    body.push_str(" endpoints no longer answer and are left out of generated lists:\n\n");
    for (target, since) in down {
        let (protocol, endpoint) = (target.protocol(), target.endpoint());
        let _ = writeln!(
            body,
            "- {protocol} `{endpoint}`, since {}",
            since.strftime("%Y-%m-%d")
        );
    }
    body.push_str(
        "\nThey return by themselves once they answer again, and this issue closes. If the node \
         is gone for good, please open a pull request that deletes its file.",
    );
    body
}

fn as_strs(contents: &BTreeMap<String, String>) -> impl Iterator<Item = (&str, &str)> {
    contents
        .iter()
        .map(|(path, text)| (path.as_str(), text.as_str()))
}
