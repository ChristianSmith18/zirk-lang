//! What a test needs to talk to a server that it started.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::Path;
use std::time::Duration;

use zirk_runtime_core::permission_grant::{
    PermissionScopes, ResourceScopes, SignedPermissionGrant,
};

/// The whole answer, if there was one.
pub fn ask(address: SocketAddr, request: &str) -> Option<String> {
    try_to_ask(address, request).ok()
}

/// The whole answer, or what happened instead.
pub fn try_to_ask(address: SocketAddr, request: &str) -> Result<String, String> {
    let start = std::time::Instant::now();
    let failed = |step: &'static str| {
        move |error: std::io::Error| format!("{step}: {error}, after {:?}", start.elapsed())
    };
    let mut stream = TcpStream::connect_timeout(&address, Duration::from_millis(100))
        .map_err(failed("connect"))?;
    (stream.set_read_timeout(Some(Duration::from_secs(2)))).map_err(failed("prepare"))?;
    (stream.write_all(request.as_bytes())).map_err(failed("write"))?;
    let mut answer = String::new();
    (stream.read_to_string(&mut answer)).map_err(failed("read"))?;
    // A server that is ending may close the connection without an answer.
    if answer.is_empty() {
        return Err(format!(
            "closed without an answer, after {:?}",
            start.elapsed()
        ));
    }
    Ok(answer)
}

/// Writes, in a user directory that exists only for a test, that the project
/// may listen at `address`. `requesters` are the packages that do it.
pub fn allow_listening(project: &Path, home: &Path, address: SocketAddr, requesters: &str) {
    use std::os::unix::fs::PermissionsExt;

    let runtime = zirk_cli::approvals::runtime_environment_for_path(project)
        .expect("the project")
        .expect("a project with a manifest");
    let security = home.join(".local/share/zirk/security");
    let approvals = security.join("approvals");
    std::fs::create_dir_all(&approvals).expect("create");
    let key = [0x5a; 32];
    let key_file = security.join("permissions.key");
    std::fs::write(&key_file, key).expect("write");
    std::fs::set_permissions(&key_file, std::fs::Permissions::from_mode(0o600)).expect("protect");
    let listen = ResourceScopes {
        network_listen: [address.to_string()].into(),
        ..Default::default()
    };
    let scopes = PermissionScopes {
        requesters: requesters
            .split(',')
            .map(|requester| (requester.to_owned(), listen.clone()))
            .collect(),
        ..Default::default()
    };
    let project = &runtime["ZIRK_RUNTIME_PROJECT_ID"];
    let grant = SignedPermissionGrant::sign(
        project.clone(),
        runtime["ZIRK_RUNTIME_MANIFEST_DIGEST"].clone(),
        scopes,
        &key,
    )
    .expect("sign");
    std::fs::write(
        approvals.join(format!("{project}.json")),
        grant.encode().expect("encode"),
    )
    .expect("write");
}
