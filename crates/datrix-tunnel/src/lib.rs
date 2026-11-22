//! SSH tunnels via the system `ssh` client (`ssh -N -L`): it brings the user's keys, agent and
//! ssh_config for free. Auth is non-interactive (`BatchMode`), so key or agent only.
//!
//! A connection config may carry `ssh_host`, `ssh_port`, `ssh_user`, `ssh_key`. [`apply`] opens the
//! tunnel, points `host`/`port` at the local end, and strips the `ssh_*` keys so drivers never see them.

use std::collections::BTreeMap;
use std::io::Read;
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub struct Tunnel {
    child: Child,
    pub local_port: u16,
}

impl Drop for Tunnel {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Hostnames/usernames go to `ssh` as arguments: no leading `-` (option injection), no whitespace
/// or shell-ish characters.
fn safe(s: &str, extra: &[char]) -> bool {
    !s.is_empty() && s.len() <= 255 && !s.starts_with('-') && s.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c) || extra.contains(&c))
}

fn port(s: &str, what: &str) -> Result<u16, String> {
    s.trim().parse::<u16>().ok().filter(|p| *p != 0).ok_or_else(|| format!("{what} must be a port number"))
}

pub fn open(ssh_host: &str, ssh_port: u16, user: &str, key: Option<&str>, db_host: &str, db_port: u16) -> Result<Tunnel, String> {
    if !safe(ssh_host, &[':']) || !safe(db_host, &[':']) || (!user.is_empty() && !safe(user, &[])) {
        return Err("SSH host or user contains characters that are not allowed".into());
    }
    if let Some(k) = key
        && !std::path::Path::new(k).is_file() {
            return Err(format!("SSH key file not found: {k}"));
        }
    // Reserve a free local port; ExitOnForwardFailure catches the (tiny) race before ssh binds it.
    let local_port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).and_then(|l| l.local_addr()).map_err(|e| e.to_string())?.port();

    let mut cmd = Command::new("ssh");
    cmd.args(["-N", "-T", "-o", "BatchMode=yes", "-o", "ExitOnForwardFailure=yes", "-o", "StrictHostKeyChecking=accept-new"])
        .args(["-o", "ConnectTimeout=15", "-o", "ServerAliveInterval=30", "-o", "ClearAllForwardings=no"])
        .arg("-L")
        .arg(format!("127.0.0.1:{local_port}:{db_host}:{db_port}"))
        .arg("-p")
        .arg(ssh_port.to_string());
    if let Some(k) = key {
        cmd.arg("-i").arg(k).args(["-o", "IdentitiesOnly=yes"]);
    }
    cmd.arg(if user.is_empty() { ssh_host.to_string() } else { format!("{user}@{ssh_host}") });
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = cmd.spawn().map_err(|e| format!("cannot run ssh (is the OpenSSH client installed?): {e}"))?;

    // Keep draining stderr so ssh can never block on a full pipe; remember the tail for errors.
    let tail = Arc::new(Mutex::new(String::new()));
    if let Some(mut err) = child.stderr.take() {
        let tail = tail.clone();
        std::thread::spawn(move || {
            let mut buf = [0u8; 512];
            while let Ok(n) = err.read(&mut buf) {
                if n == 0 {
                    break;
                }
                let mut t = tail.lock().unwrap();
                t.push_str(&String::from_utf8_lossy(&buf[..n]));
                if t.len() > 4096 {
                    let cut = t.len() - 4096;
                    let cut = (cut..t.len()).find(|i| t.is_char_boundary(*i)).unwrap_or(t.len());
                    t.drain(..cut);
                }
            }
        });
    }

    let mut tunnel = Tunnel { child, local_port };
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, local_port));
    let deadline = Instant::now() + Duration::from_secs(25);
    loop {
        if let Ok(Some(status)) = tunnel.child.try_wait() {
            std::thread::sleep(Duration::from_millis(100)); // let the reader thread catch up
            let msg = tail.lock().unwrap().trim().to_string();
            return Err(format!("SSH tunnel failed ({status}): {}", if msg.is_empty() { "no output".into() } else { msg }));
        }
        if TcpStream::connect_timeout(&addr, Duration::from_millis(250)).is_ok() {
            return Ok(tunnel);
        }
        if Instant::now() > deadline {
            return Err("SSH tunnel timed out".into());
        }
        std::thread::sleep(Duration::from_millis(150));
    }
}

/// Opens the tunnel described by `options` (if any) and rewrites `host`/`port`. Always strips `ssh_*`.
pub fn apply(options: &mut BTreeMap<String, String>) -> Result<Option<Tunnel>, String> {
    let get = |o: &BTreeMap<String, String>, k: &str| o.get(k).map(|v| v.trim().to_string()).unwrap_or_default();
    let (host, sport, user, key) = (get(options, "ssh_host"), get(options, "ssh_port"), get(options, "ssh_user"), get(options, "ssh_key"));
    let (db_host, db_port) = (get(options, "host"), get(options, "port"));
    options.retain(|k, _| !k.starts_with("ssh_"));
    if host.is_empty() {
        return Ok(None);
    }
    let sport = if sport.is_empty() { 22 } else { port(&sport, "SSH port")? };
    let db_host = if db_host.is_empty() { "127.0.0.1".to_string() } else { db_host };
    let t = open(&host, sport, &user, (!key.is_empty()).then_some(key.as_str()), &db_host, port(&db_port, "Database port")?)?;
    options.insert("host".into(), "127.0.0.1".into());
    options.insert("port".into(), t.local_port.to_string());
    Ok(Some(t))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_option_injection_and_junk() {
        for bad in ["-oProxyCommand=calc", "a b", "a;b", "", "host\n"] {
            assert!(!safe(bad, &[':']), "{bad}");
        }
        assert!(safe("db.example.com", &[':']) && safe("::1", &[':']) && safe("deploy_1", &[]));
        assert!(open("-oProxyCommand=x", 22, "", None, "db", 5432).is_err());
        assert!(open("h", 22, "-x", None, "db", 5432).is_err());
    }

    #[test]
    fn no_ssh_host_means_no_tunnel_and_keys_are_stripped() {
        let mut o: BTreeMap<String, String> = [("host", "h"), ("port", "1"), ("ssh_user", "u"), ("ssh_key", "k")]
            .into_iter()
            .map(|(a, b)| (a.into(), b.into()))
            .collect();
        assert!(apply(&mut o).unwrap().is_none());
        assert_eq!(o.keys().collect::<Vec<_>>(), ["host", "port"]);
    }

    /// DATRIX_TEST_SSH=host:port:user:keyfile  DATRIX_TEST_SSH_DB=dbhost:dbport (a Postgres reachable from the ssh host)
    #[test]
    fn live_forward_reaches_postgres() {
        let (Ok(s), Ok(d)) = (std::env::var("DATRIX_TEST_SSH"), std::env::var("DATRIX_TEST_SSH_DB")) else { return };
        let p: Vec<&str> = s.splitn(4, ':').collect();
        let (dh, dp) = d.rsplit_once(':').unwrap();
        let mut o: BTreeMap<String, String> = [("host", dh), ("port", dp), ("ssh_host", p[0]), ("ssh_port", p[1]), ("ssh_user", p[2]), ("ssh_key", p[3])]
            .into_iter()
            .map(|(a, b)| (a.into(), b.into()))
            .collect();
        let t = apply(&mut o).unwrap().expect("tunnel");
        assert_eq!(o["host"], "127.0.0.1");
        // Postgres SSLRequest: the server answers a single 'S' or 'N'.
        use std::io::{Read, Write};
        let mut c = TcpStream::connect(("127.0.0.1", t.local_port)).unwrap();
        c.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        c.write_all(&[0, 0, 0, 8, 4, 0xd2, 0x16, 0x2f]).unwrap();
        let mut b = [0u8; 1];
        c.read_exact(&mut b).unwrap();
        assert!(b[0] == b'S' || b[0] == b'N');
        drop(t);
        std::thread::sleep(Duration::from_millis(500));
        assert!(TcpStream::connect_timeout(&SocketAddr::from((Ipv4Addr::LOCALHOST, o["port"].parse().unwrap())), Duration::from_millis(500)).is_err(), "tunnel must close on drop");
    }
}
