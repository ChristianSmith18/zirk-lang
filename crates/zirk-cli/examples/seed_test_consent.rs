//! Test-only helper: saves the exact-resource consent that answering `y` to a
//! runtime permission prompt would leave behind, so interoperability scripts
//! can run without a terminal. It never replaces an existing approval key.
//!
//! Usage: `seed_test_consent <project> <test-home> <capability>=<resource>...`

use std::io::Write as _;
use std::path::Path;

use zirk_runtime_core::permission_grant::{
    APPLICATION_REQUESTER, PermissionScopes, SignedPermissionGrant,
};

fn write_private(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)?.write_all(contents)
}

fn main() {
    let arguments = std::env::args().skip(1).collect::<Vec<_>>();
    let [project, home, grants @ ..] = arguments.as_slice() else {
        panic!("usage: seed_test_consent <project> <test-home> <capability>=<resource>...");
    };

    let mut scopes = PermissionScopes::default();
    for grant in grants {
        let (capability, resource) = grant.split_once('=').expect("<capability>=<resource>");
        let application = scopes.of_mut(APPLICATION_REQUESTER);
        let target = match capability {
            "network.connect" => &mut application.network_connect,
            "network.udp.listen" => &mut application.network_udp_listen,
            _ => panic!("unsupported test capability `{capability}`"),
        };
        target.insert(resource.to_owned());
    }

    let runtime = zirk_cli::approvals::runtime_environment_for_path(Path::new(project))
        .expect("runtime identity")
        .expect("a project with a manifest");
    let data = if cfg!(windows) {
        "AppData/Local/Zirk"
    } else {
        ".local/share/zirk"
    };
    let security = Path::new(home).join(data).join("security");
    let approvals = security.join("approvals");
    std::fs::create_dir_all(&approvals).expect("approval directory");

    let key = [0x5a; 32];
    write_private(&security.join("permissions.key"), &key).expect("new test approval key");
    let project_id = &runtime["ZIRK_RUNTIME_PROJECT_ID"];
    let signed = SignedPermissionGrant::sign(
        project_id.clone(),
        runtime["ZIRK_RUNTIME_MANIFEST_DIGEST"].clone(),
        scopes,
        &key,
    )
    .expect("signed consent");
    write_private(
        &approvals.join(format!("{project_id}.json")),
        signed.encode().expect("encoded consent").as_bytes(),
    )
    .expect("consent record");
}
