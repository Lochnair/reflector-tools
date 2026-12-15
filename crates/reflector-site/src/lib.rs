use reflector_core::node::Node;
use wasm_bindgen::prelude::wasm_bindgen;

/// Turns a node file into the pool unravel reads, to show that the shared code
/// runs on bunny.
#[wasm_bindgen]
pub fn pool(node: &str) -> Result<String, String> {
    let node = Node::parse(node)?;
    serde_json::to_string_pretty(&node.endpoints).map_err(|error| error.to_string())
}
