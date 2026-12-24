// SPDX-License-Identifier: GPL-3.0-or-later
//! The only way out of the box of Neon.
//!
//! The box has no network but a loopback of its own, so nothing of this machine (Keyper, for one) is there. A socket in its home leads
//! to this door, which the Dive holds outside: it opens a few names of Google, on 443, and nothing else. What goes through is
//! TLS from end to end, and is not read. Inside, [`inside`] is the proxy that `agy` is told of; it decides nothing.

use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::path::Path;
use std::time::Duration;

use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UnixListener, UnixStream};
use tokio::process::Command;
use tokio::task::{JoinHandle, JoinSet};

/// Where the login is renewed, and where the models are. A name that is missing here shows in the trace as `neon.door`.
const HOSTS: [&str; 3] = ["oauth2.googleapis.com", "cloudcode-pa.googleapis.com", "daily-cloudcode-pa.googleapis.com"];

/// The socket, in the home of the box.
pub const SOCKET: &str = "door";
const REACHES_IN: Duration = Duration::from_secs(10);

/// Open while this is held. Dropped, whatever went through it ends too.
pub struct Door(JoinHandle<()>);

impl Drop for Door {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl Door {
    pub fn open(home: &Path) -> std::io::Result<Self> {
        let calls = UnixListener::bind(home.join(SOCKET))?;
        Ok(Self(tokio::spawn(async move {
            let mut going = JoinSet::new();
            loop {
                tokio::select! {
                    call = calls.accept(), if going.len() < 32 => match call {
                        Ok((call, _)) => drop(going.spawn(through(call))),
                        Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
                    },
                    Some(_) = going.join_next() => {}
                }
            }
        })))
    }
}

async fn through(mut call: UnixStream) {
    let Ok(Some(head)) = tokio::time::timeout(REACHES_IN, head_of(&mut call)).await else { return };
    let Some(host) = wanted(&head) else {
        crate::trace::emit("neon.door", json!({ "refused": of_google(&head) }));
        let _ = call.write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n").await;
        return;
    };
    let Ok(Some(mut there)) = tokio::time::timeout(REACHES_IN, reach(host)).await else {
        let _ = call.write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n").await;
        return;
    };
    if call.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n").await.is_ok() {
        let _ = tokio::io::copy_bidirectional(&mut call, &mut there).await;
    }
}

/// The head of a request, up to its empty line. Nobody sends more before the answer.
async fn head_of(call: &mut UnixStream) -> Option<String> {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() > 8192 {
            return None;
        }
        head.push(call.read_u8().await.ok()?);
    }
    String::from_utf8(head).ok()
}

/// The name of the list that this asks for, or none.
fn wanted(head: &str) -> Option<&'static str> {
    let mut words = head.lines().next()?.split(' ');
    let (method, to) = (words.next()?, words.next()?);
    let name = to.strip_suffix(":443").filter(|_| method == "CONNECT")?;
    HOSTS.into_iter().find(|host| host.eq_ignore_ascii_case(name))
}

/// What was refused, for the trace: a name of Google, or only that it was none. Anything else could say whatever the box wants.
fn of_google(head: &str) -> &str {
    let name = head.lines().next().and_then(|line| line.split(' ').nth(1)).and_then(|to| to.strip_suffix(":443")).unwrap_or_default();
    let plain = name.len() <= 60 && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-.".contains(&b));
    if plain && [".googleapis.com", ".google.com", ".google", ".goog"].iter().any(|end| name.ends_with(end)) { name } else { "other" }
}

/// Whether an address is out on the internet: a name of the list may not lead back to this machine or to its network.
fn is_out(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            !(v4.is_private() || v4.is_loopback() || v4.is_link_local() || v4.is_documentation() || a == 0 || a >= 224 || a == 100 && b & 0xc0 == 64)
        }
        // 2002::/16 holds an address of the other kind.
        IpAddr::V6(v6) => v6.segments()[0] & 0xe000 == 0x2000 && v6.segments()[0] != 0x2002 && v6 != Ipv6Addr::LOCALHOST,
    }
}

#[cfg(test)]
thread_local! {
    /// Who stands for Google. A test never calls the real one.
    pub(crate) static GOOGLE: std::cell::Cell<Option<SocketAddr>> = const { std::cell::Cell::new(None) };
}

async fn reach(host: &str) -> Option<TcpStream> {
    #[cfg(test)]
    let found = GOOGLE.get().into_iter().filter(|_| !host.is_empty());
    #[cfg(not(test))]
    let found = tokio::net::lookup_host((host, 443)).await.ok()?.filter(|at: &SocketAddr| is_out(at.ip()));
    for at in found {
        if let Ok(there) = TcpStream::connect(at).await {
            return Some(there);
        }
    }
    None
}

/// The first program in the box: it starts `agy`, and hands its calls to the door. It ends with it.
pub async fn inside(home: &Path, program: &[String]) -> std::io::Result<()> {
    let [agy, rest @ ..] = program else { return Ok(()) };
    let calls = TcpListener::bind("127.0.0.1:0").await?;
    let proxy = format!("http://{}", calls.local_addr()?);
    let mut child = Command::new(agy).args(rest).envs([("HTTPS_PROXY", &proxy), ("HTTP_PROXY", &proxy)]).kill_on_drop(true).spawn()?;
    let mut going = JoinSet::new();
    loop {
        tokio::select! {
            ended = child.wait() => return ended.map(|_| ()),
            Ok((mut call, _)) = calls.accept() => {
                let door = home.join(SOCKET);
                going.spawn(async move {
                    if let Ok(mut there) = UnixStream::connect(door).await {
                        let _ = tokio::io::copy_bidirectional(&mut call, &mut there).await;
                    }
                });
            }
            Some(_) = going.join_next() => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Not a test: the binary of the tests is what stands in the box for `lume-dived`, and this is how it gets here.
    #[tokio::test]
    #[ignore = "only in the box"]
    async fn stands_in_the_box() {
        let program: Vec<String> = std::env::args().skip_while(|arg| arg != "--").skip(1).collect();
        inside(Path::new(crate::model_cli::NEON_HOME), &program).await.unwrap();
    }

    #[test]
    fn only_the_names_of_the_list_are_wanted() {
        assert_eq!(wanted("CONNECT oauth2.googleapis.com:443 HTTP/1.1\r\n\r\n"), Some("oauth2.googleapis.com"));
        for no in [
            "CONNECT 127.0.0.1:14746 HTTP/1.1", "CONNECT localhost:443 HTTP/1.1", "CONNECT 127.0.0.1:443 HTTP/1.1", "CONNECT [::1]:443 HTTP/1.1",
            "CONNECT oauth2.googleapis.com:80 HTTP/1.1", "CONNECT oauth2.googleapis.com:14746 HTTP/1.1", "CONNECT oauth2.googleapis.com.evil.com:443 HTTP/1.1",
            "CONNECT evil.com/oauth2.googleapis.com:443 HTTP/1.1", "CONNECT x@oauth2.googleapis.com:443 HTTP/1.1", "CONNECT drive.googleapis.com:443 HTTP/1.1",
            "GET http://127.0.0.1:14746/v1/google/lease HTTP/1.1", "GET http://oauth2.googleapis.com:443 HTTP/1.1", "CONNECT  oauth2.googleapis.com:443", "", "CONNECT",
        ] {
            assert_eq!(wanted(no), None, "{no}");
        }
    }

    #[test]
    fn what_is_refused_is_told_only_when_it_is_a_name_of_google() {
        assert_eq!(of_google("CONNECT www.googleapis.com:443 HTTP/1.1"), "www.googleapis.com");
        for other in ["CONNECT secret.evil.com:443 HTTP/1.1", "CONNECT to ken.google.com:443", "GET / HTTP/1.1", ""] {
            assert_eq!(of_google(other), "other", "{other}");
        }
    }

    #[test]
    fn a_name_may_not_lead_back_to_this_machine_or_its_network() {
        for out in ["142.250.1.1", "2607:f8b0::1"] {
            assert!(is_out(out.parse().unwrap()), "{out}");
        }
        for near in ["127.0.0.1", "0.0.0.0", "10.0.0.1", "192.168.0.2", "172.16.3.4", "169.254.169.254", "100.100.0.1", "224.0.0.1", "255.255.255.255", "::1", "::", "fe80::1", "fd00::1", "::ffff:127.0.0.1", "2002:7f00:1::"] {
            assert!(!is_out(near.parse().unwrap()), "{near}");
        }
    }

    #[tokio::test]
    async fn the_door_lets_google_through_and_refuses_the_rest() {
        let home = std::env::temp_dir().join(format!("lume-dived-door-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let google = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let door = Door::open(&home).unwrap();
        let ask = async |host: &str| {
            let mut call = UnixStream::connect(home.join(SOCKET)).await.unwrap();
            call.write_all(format!("CONNECT {host} HTTP/1.1\r\nHost: {host}\r\n\r\n").as_bytes()).await.unwrap();
            let head = head_of(&mut call).await.unwrap();
            (head.split(' ').nth(1).unwrap().to_string(), call)
        };
        assert_eq!(ask("oauth2.googleapis.com:443").await.0, "502", "nobody stands for Google yet");
        GOOGLE.set(Some(google.local_addr().unwrap()));
        assert_eq!(ask(&google.local_addr().unwrap().to_string()).await.0, "403");
        assert_eq!(ask("127.0.0.1:14746").await.0, "403");
        let (said, mut call) = ask("oauth2.googleapis.com:443").await;
        assert_eq!(said, "200");
        let (mut there, _) = google.accept().await.unwrap();
        call.write_all(b"oi").await.unwrap();
        let mut got = [0; 2];
        there.read_exact(&mut got).await.unwrap();
        assert_eq!(&got, b"oi");
        drop(door);
        assert_eq!(tokio::time::timeout(Duration::from_secs(2), there.read(&mut got)).await.unwrap().unwrap(), 0, "it ends with the door");
        GOOGLE.set(None);
        let _ = std::fs::remove_dir_all(home);
    }
}
