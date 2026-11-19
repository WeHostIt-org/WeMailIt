//! Guards the committed `OpenAPI` contract against drift.

use std::path::PathBuf;

#[test]
fn committed_openapi_json_is_up_to_date() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../api/openapi.json");
    let committed = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()))
        // Tolerate CRLF checkouts on Windows.
        .replace("\r\n", "\n");
    let generated = wemailit_server::api::openapi_pretty_json().unwrap();
    assert!(
        committed == generated,
        "api/openapi.json is stale. Regenerate it with `scripts/gen-openapi.sh` and commit the result."
    );
}
