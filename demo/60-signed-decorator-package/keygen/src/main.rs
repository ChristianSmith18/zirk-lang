use std::fs;
use std::path::PathBuf;

use base64::Engine as _;
use ring::signature::{Ed25519KeyPair, KeyPair as _};

fn main() {
    let path = std::env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .expect("usage: keygen <private-key-output-path>");
    let encoded = Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new())
        .expect("generate an ephemeral Ed25519 key");
    let pair = Ed25519KeyPair::from_pkcs8(encoded.as_ref()).expect("parse generated key");
    fs::write(&path, encoded.as_ref()).expect("write private key file");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))
            .expect("restrict private key file permissions");
    }
    println!(
        "{}",
        base64::engine::general_purpose::STANDARD.encode(pair.public_key().as_ref())
    );
}
