//! The protocol as JSON Schema (draft-07), for clients written in other languages: one
//! document, `docs/protocol/schema.json`, with every wire type in its `definitions`. A frame
//! on the WebSocket is an [`Up`] (client → server) or a [`Down`] (server → client); a view's
//! data (a `snap`'s `data`, and what a `delta`'s ops build) is a [`View`]'s `data`; the HTTP
//! endpoints' bodies are a [`Descriptor`], a [`PairRequest`] and [`Paired`], and a [`Blob`].
//!
//! Built with the `schema` feature (and in this crate's tests, which keep the published file
//! current). `docs/protocol/asyncapi.yaml` describes the socket and points into it.

use crate::View;
use crate::wire::{Blob, Descriptor, Down, PairRequest, Paired, Up};
use schemars::generate::SchemaSettings;
use serde_json::{Value, json};

/// Where the published document lives, from the repository's root.
pub const PATH: &str = "docs/protocol/schema.json";

/// The whole protocol as one JSON Schema document.
pub fn document() -> Value {
    let mut generator = SchemaSettings::draft07().into_generator();
    // Each root is named, so each lands in `definitions` for the AsyncAPI document to point at.
    let roots = [
        generator.subschema_for::<Up>(),
        generator.subschema_for::<Down>(),
        generator.subschema_for::<View>(),
        generator.subschema_for::<Descriptor>(),
        generator.subschema_for::<PairRequest>(),
        generator.subschema_for::<Paired>(),
        generator.subschema_for::<Blob>(),
    ];
    let frames: Vec<Value> = roots[..2].iter().map(|s| s.as_value().clone()).collect();
    json!({
        "$schema": "http://json-schema.org/draft-07/schema#",
        "title": format!("Flotilla protocol {}", crate::PROTOCOL),
        "description": "Every frame on the WebSocket (/v1/ws) is one JSON object, an Up \
            (client to server) or a Down (server to client). A view's data (a snap's data, and \
            what a delta's ops build) is a View's data. The HTTP bodies: Descriptor (GET \
            /.well-known/flotilla), PairRequest and Paired (POST /v1/pair), Blob (PUT \
            /v1/blobs). Generated from flotilla-proto by its tests; don't edit it by hand.",
        "x-flotilla-protocol": crate::PROTOCOL,
        "x-flotilla-capabilities": crate::wire::CAPABILITIES,
        "anyOf": frames,
        "definitions": generator.take_definitions(true),
    })
}

/// [`document`] as the file holds it: keys sorted, so it's the same whether or not
/// `serde_json` keeps insertion order (another crate in the build may turn that on).
pub fn render() -> String {
    let mut s = serde_json::to_string_pretty(&sorted(document())).expect("a schema is JSON");
    s.push('\n');
    s
}

fn sorted(v: Value) -> Value {
    match v {
        Value::Object(map) => {
            let mut entries: Vec<(String, Value)> = map.into_iter().collect();
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            Value::Object(entries.into_iter().map(|(k, v)| (k, sorted(v))).collect())
        }
        Value::Array(items) => Value::Array(items.into_iter().map(sorted).collect()),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn published() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join(PATH)
    }

    /// The published schema is this crate's types: a wire change shows up in the diff. To
    /// write it: `FLOTILLA_WRITE_SCHEMA=1 cargo test -p flotilla-proto schema`.
    #[test]
    fn the_published_schema_is_current() {
        let now = render();
        let path = published();
        if std::env::var_os("FLOTILLA_WRITE_SCHEMA").is_some() {
            std::fs::write(&path, &now).expect("write the schema");
            return;
        }
        let held = std::fs::read_to_string(&path).unwrap_or_default();
        assert!(
            held == now,
            "{PATH} is out of date with flotilla-proto's types: run \
             `FLOTILLA_WRITE_SCHEMA=1 cargo test -p flotilla-proto schema` and commit it"
        );
    }

    /// The roots `asyncapi.yaml` points at (`#/definitions/Up` and so on) are there.
    #[test]
    fn the_roots_are_defined() {
        let doc = document();
        let defs = doc["definitions"].as_object().unwrap();
        for root in [
            "Up",
            "Down",
            "View",
            "Descriptor",
            "PairRequest",
            "Paired",
            "Blob",
        ] {
            assert!(
                defs.contains_key(root),
                "{root} isn't in the schema's definitions"
            );
        }
    }
}
