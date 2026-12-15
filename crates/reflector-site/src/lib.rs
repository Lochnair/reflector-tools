//! Answers requests for the registry. `shim.js` does what only JavaScript can.

use reflector_core::{
    query::{List, Query},
    registry::Registry,
};
use wasm_bindgen::prelude::wasm_bindgen;

const PLAIN: &str = "text/plain; charset=utf-8";

#[wasm_bindgen(getter_with_clone)]
pub struct Answer {
    pub status: u16,
    pub content_type: String,
    pub body: String,
}

impl Answer {
    fn new(status: u16, content_type: &str, body: String) -> Self {
        Self {
            status,
            content_type: content_type.to_owned(),
            body,
        }
    }

    fn error(status: u16, message: &str) -> Self {
        Self::new(status, PLAIN, format!("{message}\n"))
    }
}

/// The page, which needs no registry to load.
#[wasm_bindgen]
pub fn page() -> String {
    include_str!("page.html").to_owned()
}

/// Answers `/v1/...`. `registry` is the text of `registry.json`, and `country`
/// the caller's, if bunny knows.
#[wasm_bindgen]
pub fn api(path: &str, query: &str, country: Option<String>, registry: &str) -> Answer {
    match path {
        "/v1/nodes" => Answer::new(200, "application/json", registry.to_owned()),
        "/v1/pool" => pool(query, country.as_deref(), registry)
            .unwrap_or_else(|(status, message)| Answer::error(status, &message)),
        _ => Answer::error(404, "not found"),
    }
}

fn pool(query: &str, country: Option<&str>, registry: &str) -> Result<Answer, (u16, String)> {
    let parameters = form_urlencoded::parse(query.trim_start_matches('?').as_bytes())
        .map(|(name, value)| (name.into_owned(), value.into_owned()));
    let query = Query::parse(parameters, country).map_err(|problem| (400, problem))?;
    let registry: Registry = serde_json::from_str(registry)
        .map_err(|error| (500, format!("reading the registry: {error}")))?;
    // An error, so that a router's download fails instead of emptying its pool.
    let List { content_type, body } = query
        .run(&registry)
        .ok_or_else(|| (404, "no reflectors match".to_owned()))?;
    Ok(Answer::new(200, content_type, body))
}
