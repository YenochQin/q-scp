//! Isolated OpenSSH server and client material for both the M0 and M2 suites.
use std::{fs, io, os::unix::fs::PermissionsExt, process::Command};

pub fn fixture(restricted: bool, posix: bool) -> io::Result<tempfile::TempDir> {
    let temp = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in("/tmp")?;
    let dir = temp.path();
    for name in ["host", "client"] {
        assert!(
            Command::new("ssh-keygen")
                .current_dir(dir)
                .args(["-q", "-N", "", "-t", "ed25519", "-f", name])
                .status()?
                .success()
        );
    }
    let root = dir.join("data");
    fs::create_dir(&root)?;
    let d = dir.display();
    let service = format!(
        "internal-sftp -d {d}/data {}",
        if posix { "" } else { "-P posix-rename" }
    );
    let force = if restricted {
        format!("ForceCommand {service}")
    } else {
        String::new()
    };
    fs::write(
        dir.join("server.conf"),
        format!(
            "HostKey {d}/host
AuthorizedKeysFile {d}/client.pub
# The private temporary directory is under world-writable /tmp.
StrictModes no
PasswordAuthentication no
KbdInteractiveAuthentication no
UsePAM no
DisableForwarding yes
Subsystem sftp {service}
{force}
"
        ),
    )?;
    fs::write(
        dir.join("known"),
        format!("fixture {}", fs::read_to_string(dir.join("host.pub"))?),
    )?;
    fs::write(
        dir.join("client.conf"),
        format!(
            "Host fixture
    ProxyCommand /usr/bin/sshd -i -e -oLogLevel=ERROR -f {d}/server.conf
    IdentityFile {d}/client
    IdentitiesOnly yes
    IdentityAgent none
    UserKnownHostsFile {d}/known
    GlobalKnownHostsFile /dev/null
"
        ),
    )?;
    Ok(temp)
}
