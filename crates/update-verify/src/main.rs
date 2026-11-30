//! Release gate: verify a Tauri updater artifact against the minisign public
//! key configured in `src-tauri/tauri.conf.json`.
//!
//! The release workflow runs this BEFORE publishing. A corrupted or stale
//! pubkey in the config would otherwise ship inside the app and make every
//! future in-app update fail signature verification — exactly the v1.2.0
//! incident recorded in RELEASE_NOTES 1.2.1.
//!
//! Usage: update-verify <artifact> <signature> [tauri.conf.json]
//! Exit code 0 = signature valid for the configured key.

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use minisign_verify::{PublicKey, Signature};

const DEFAULT_CONFIG: &str = "src-tauri/tauri.conf.json";

fn fail(message: &str) -> ! {
    eprintln!("update-verify: {message}");
    std::process::exit(1);
}

fn main() {
    let mut args = std::env::args().skip(1);
    let artifact = args.next().unwrap_or_else(|| {
        fail("usage: update-verify <artifact> <signature> [tauri.conf.json]");
    });
    let signature_path = args.next().unwrap_or_else(|| {
        fail("usage: update-verify <artifact> <signature> [tauri.conf.json]");
    });
    let config_path = args.next().unwrap_or_else(|| DEFAULT_CONFIG.into());

    let config_text = std::fs::read_to_string(&config_path)
        .unwrap_or_else(|error| fail(&format!("cannot read {config_path}: {error}")));
    let config: serde_json::Value = serde_json::from_str(&config_text)
        .unwrap_or_else(|error| fail(&format!("cannot parse {config_path}: {error}")));
    let pubkey_b64 = config["plugins"]["updater"]["pubkey"]
        .as_str()
        .unwrap_or_else(|| fail("plugins.updater.pubkey is missing in tauri.conf.json"));
    let pubkey_text = String::from_utf8(
        STANDARD
            .decode(pubkey_b64.trim())
            .unwrap_or_else(|error| fail(&format!("pubkey is not valid base64: {error}"))),
    )
    .unwrap_or_else(|_| fail("pubkey does not decode to UTF-8 minisign text"));
    let key = PublicKey::decode(&pubkey_text)
        .unwrap_or_else(|_| fail("pubkey does not decode to a valid minisign key"));
    println!("pubkey: {}", key.untrusted_comment().unwrap_or("minisign public key"));

    let mut signature_text = std::fs::read_to_string(&signature_path)
        .unwrap_or_else(|error| fail(&format!("cannot read {signature_path}: {error}")));
    // Tauri writes the .sig asset as a single base64 line wrapping the whole
    // minisign block; accept both that and a raw minisign file.
    if !signature_text.contains("untrusted comment:") {
        signature_text = String::from_utf8(
            STANDARD
                .decode(signature_text.trim())
                .unwrap_or_else(|error| fail(&format!("signature is not valid base64: {error}"))),
        )
        .unwrap_or_else(|_| fail("signature does not decode to minisign text"));
    }
    let signature = Signature::decode(&signature_text)
        .unwrap_or_else(|_| fail("signature does not decode to a valid minisign signature"));
    println!("signature trusted comment: {}", signature.trusted_comment());

    let data = std::fs::read(&artifact)
        .unwrap_or_else(|error| fail(&format!("cannot read {artifact}: {error}")));
    match key.verify(&data, &signature, false) {
        Ok(()) => {
            println!("update-verify: OK ({} bytes)", data.len());
        }
        Err(error) => {
            fail(&format!("signature verification FAILED: {error:?}"));
        }
    }
}
