use anyhow::{Context, bail};
use jiff::{Timestamp, ToSpan};
use jsonwebtoken::{Algorithm, EncodingKey, Header};
use reflector_core::tree::{MAX_FILE_BYTES, is_node_area};
use reqwest::{Client, Method, RequestBuilder};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    time::Duration,
};

const API: &str = "https://api.github.com";

pub enum Auth {
    /// Posts results.
    App { id: u64, key: EncodingKey },
    /// Only reads, and prints what it would have posted.
    DryRun { token: Option<String> },
}

/// The registry repository, as the prober sees it.
pub struct GitHub {
    http: Client,
    repo: String,
    auth: Auth,
    installation: Option<InstallationToken>,
    /// File contents by blob hash.
    blobs: HashMap<String, String>,
}

#[derive(Deserialize)]
struct InstallationToken {
    token: String,
    expires_at: Timestamp,
}

#[derive(Deserialize)]
pub struct PullRequest {
    pub number: u64,
    pub user: User,
    pub head: Commit,
}

#[derive(Deserialize)]
pub struct User {
    pub login: String,
}

#[derive(Deserialize)]
pub struct Commit {
    pub sha: String,
}

#[derive(Deserialize)]
pub struct CheckRun {
    pub conclusion: Option<String>,
    pub completed_at: Option<Timestamp>,
}

#[derive(Deserialize)]
pub struct Issue {
    pub number: u64,
    pub title: String,
    pub state: String,
    pub created_at: Timestamp,
}

/// Files in the node area by path.
pub type Files = BTreeMap<String, File>;

#[derive(Clone, PartialEq, Eq, Deserialize)]
pub struct File {
    mode: String,
    sha: String,
    size: Option<u64>,
}

impl GitHub {
    pub fn new(repo: String, auth: Auth) -> anyhow::Result<Self> {
        let http = Client::builder()
            .user_agent("reflector-prober")
            .timeout(Duration::from_secs(30))
            .build()?;
        Ok(Self {
            http,
            repo,
            auth,
            installation: None,
            blobs: HashMap::new(),
        })
    }

    pub async fn head(&mut self, branch: &str) -> anyhow::Result<String> {
        let commit: Commit = self.get(&format!("/commits/{branch}")).await?;
        Ok(commit.sha)
    }

    pub async fn open_pull_requests(&mut self) -> anyhow::Result<Vec<PullRequest>> {
        self.get("/pulls?state=open&per_page=100").await
    }

    /// Where a pull request left the branch it wants to be merged into.
    pub async fn merge_base(&mut self, base: &str, head: &str) -> anyhow::Result<String> {
        #[derive(Deserialize)]
        struct Comparison {
            merge_base_commit: Commit,
        }
        let path = format!("/compare/{base}...{head}?per_page=1");
        let comparison: Comparison = self.get(&path).await?;
        Ok(comparison.merge_base_commit.sha)
    }

    pub async fn files(&mut self, commit: &str) -> anyhow::Result<Files> {
        #[derive(Deserialize)]
        struct Tree {
            tree: Vec<Entry>,
            truncated: bool,
        }
        #[derive(Deserialize)]
        struct Entry {
            path: String,
            #[serde(rename = "type")]
            kind: String,
            #[serde(flatten)]
            file: File,
        }
        let path = format!("/git/trees/{commit}?recursive=1");
        let Tree { tree, truncated } = self.get(&path).await?;
        if truncated {
            bail!("the file list of {commit} is too long for GitHub to return");
        }
        Ok(tree
            .into_iter()
            .filter(|entry| entry.kind != "tree" && is_node_area(&entry.path))
            .map(|entry| (entry.path, entry.file))
            .collect())
    }

    /// The text of every file. The inner error is the pull request's fault.
    pub async fn read(
        &mut self,
        files: &Files,
    ) -> anyhow::Result<Result<BTreeMap<String, String>, String>> {
        let mut contents = BTreeMap::new();
        for (path, File { mode, sha, size }) in files {
            // Anything else is a symlink, a submodule or executable.
            if mode != "100644" || size.is_none_or(|size| size > MAX_FILE_BYTES) {
                let problem =
                    format!("{path}: must be a regular file of at most {MAX_FILE_BYTES} bytes");
                return Ok(Err(problem));
            }
            if !self.blobs.contains_key(sha) {
                let request = self
                    .request(Method::GET, &format!("/git/blobs/{sha}"))
                    .await?
                    .header("accept", "application/vnd.github.raw+json");
                let bytes = send(request).await?.bytes().await?;
                let Ok(text) = String::from_utf8(bytes.into()) else {
                    return Ok(Err(format!("{path}: must be UTF-8 text")));
                };
                self.blobs.insert(sha.clone(), text);
            }
            contents.insert(path.clone(), self.blobs[sha].clone());
        }
        Ok(Ok(contents))
    }

    /// Our own finished verdicts on a commit, newest first.
    pub async fn verdicts(&mut self, sha: &str) -> anyhow::Result<Vec<CheckRun>> {
        #[derive(Deserialize)]
        struct CheckRuns {
            check_runs: Vec<CheckRun>,
        }
        let app = match &self.auth {
            Auth::App { id, .. } => format!("&app_id={id}"),
            Auth::DryRun { .. } => String::new(),
        };
        let path =
            format!("/commits/{sha}/check-runs?check_name=probe&filter=all&per_page=100{app}");
        let CheckRuns { mut check_runs } = self.get(&path).await?;
        check_runs.sort_by_key(|run| std::cmp::Reverse(run.completed_at));
        Ok(check_runs)
    }

    pub async fn report(
        &mut self,
        sha: &str,
        ok: bool,
        title: &str,
        summary: &str,
    ) -> anyhow::Result<()> {
        let check_run = json!({
            "name": "probe",
            "head_sha": sha,
            "status": "completed",
            "conclusion": if ok { "success" } else { "failure" },
            "output": { "title": title, "summary": summary },
        });
        self.write(Method::POST, "/check-runs", check_run).await
    }

    /// The latest issues with a label, newest first, open or not.
    pub async fn issues(&mut self, label: &str) -> anyhow::Result<Vec<Issue>> {
        self.get(&format!("/issues?state=all&labels={label}&per_page=100"))
            .await
    }

    pub async fn open_issue(&mut self, title: &str, body: &str, label: &str) -> anyhow::Result<()> {
        let issue = json!({ "title": title, "body": body, "labels": [label] });
        self.write(Method::POST, "/issues", issue).await
    }

    pub async fn close_issue(&mut self, number: u64, comment: &str) -> anyhow::Result<()> {
        let path = format!("/issues/{number}");
        self.write(
            Method::POST,
            &format!("{path}/comments"),
            json!({ "body": comment }),
        )
        .await?;
        self.write(Method::PATCH, &path, json!({ "state": "closed" }))
            .await
    }

    async fn get<T: DeserializeOwned>(&mut self, path: &str) -> anyhow::Result<T> {
        let request = self.request(Method::GET, path).await?;
        Ok(send(request).await?.json().await?)
    }

    async fn write(&mut self, method: Method, path: &str, body: Value) -> anyhow::Result<()> {
        if matches!(self.auth, Auth::DryRun { .. }) {
            println!("would {method} {path}: {body:#}");
            return Ok(());
        }
        let request = self.request(method, path).await?.json(&body);
        send(request).await?;
        Ok(())
    }

    async fn request(&mut self, method: Method, path: &str) -> anyhow::Result<RequestBuilder> {
        self.refresh_token()
            .await
            .context("authenticating as the GitHub App")?;
        let token = match &self.auth {
            Auth::App { .. } => self.installation.as_ref().map(|i| &i.token),
            Auth::DryRun { token } => token.as_ref(),
        };
        let url = format!("{API}/repos/{}{path}", self.repo);
        let request = self.http.request(method, url);
        Ok(match token {
            Some(token) => request.bearer_auth(token),
            None => request,
        })
    }

    async fn refresh_token(&mut self) -> anyhow::Result<()> {
        let Auth::App { id, key } = &self.auth else {
            return Ok(());
        };
        let now = Timestamp::now();
        if let Some(current) = &self.installation
            && current.expires_at > now + 5.minutes()
        {
            return Ok(());
        }
        // Backdated a minute, as GitHub recommends against clock drift.
        let claims = json!({
            "iss": id.to_string(),
            "iat": now.as_second() - 60,
            "exp": now.as_second() + 540,
        });
        let jwt = jsonwebtoken::encode(&Header::new(Algorithm::RS256), &claims, key)?;

        #[derive(Deserialize)]
        struct Installation {
            id: u64,
        }
        let url = format!("{API}/repos/{}/installation", self.repo);
        let request = self.http.get(url).bearer_auth(&jwt);
        let Installation { id } = send(request).await?.json().await?;
        let url = format!("{API}/app/installations/{id}/access_tokens");
        let request = self.http.post(url).bearer_auth(&jwt);
        self.installation = Some(send(request).await?.json().await?);
        Ok(())
    }
}

async fn send(request: RequestBuilder) -> anyhow::Result<reqwest::Response> {
    let response = request.send().await?;
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    let url = response.url().clone();
    let body = response.text().await.unwrap_or_default();
    bail!("{url}: {status} {body}")
}
