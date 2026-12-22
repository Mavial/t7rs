//! The server program itself, as people run it.

use std::net::{SocketAddr, TcpListener, UdpSocket};
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::time::Duration;

use t7_proto::*;
use tokio::net::TcpStream;

use crate::harness::{HOME, TestClient, claim, claim_token, data_dir};

/// The program with its config in `dir`.
fn t7_server(dir: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_t7-server"));
    command.arg("--config").arg(dir.join("t7-server.toml")).args(args).stdout(Stdio::null()).stderr(Stdio::null());
    command
}

/// Stops the program when dropped, so also when the test fails.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Runs it on a free port and waits until it listens. The port is below those
/// systems hand out, so no other test's connection takes it before the program does.
async fn run(dir: &Path) -> (Running, SocketAddr) {
    let free = |addr: &SocketAddr| TcpListener::bind(addr).is_ok() && UdpSocket::bind(addr).is_ok();
    let addr = std::iter::repeat_with(|| SocketAddr::from((HOME, fastrand::u16(20_000..30_000)))).find(free).unwrap();
    let running = Running(t7_server(dir, &["--bind", &addr.to_string()]).spawn().unwrap());
    let listens = async {
        while TcpStream::connect(addr).await.is_err() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), listens).await.expect("it never listened");
    (running, addr)
}

/// The first run writes a config to edit and prints how to claim the server;
/// a later one keeps the config, and `owner reset` hands the server on.
#[tokio::test]
async fn it_starts_from_nothing_and_keeps_what_you_edit() {
    let dir = data_dir("program");
    let (running, addr) = run(&dir).await;
    let (owner, _, channels) = claim(addr, &dir, HOME).await;
    assert!(channels.iter().any(|c| c.name == "Lobby" && c.default));
    drop((owner, running));

    let config = dir.join("t7-server.toml");
    let written = std::fs::read_to_string(&config).unwrap();
    assert!(written.contains("name = \"T7 Server\""), "{written}");
    std::fs::write(&config, written.replace("name = \"T7 Server\"", "name = \"Ours\"")).unwrap();

    let Output { status, stdout, .. } =
        t7_server(&dir, &["owner", "reset"]).stdout(Stdio::piped()).spawn().unwrap().wait_with_output().unwrap();
    let said = String::from_utf8(stdout).unwrap();
    assert!(status.success() && said.contains(&format!("claim token: {}", claim_token(&dir))), "{said}");

    let (_running, addr) = run(&dir).await;
    let (_, welcome) = TestClient::connect(addr, "newcomer", None).await;
    let S2C::Welcome { server, .. } = welcome else { panic!("{welcome:?}") };
    assert_eq!(server.name, "Ours");

    std::fs::write(&config, "name = 5").unwrap();
    let status = t7_server(&dir, &[]).status().unwrap();
    assert!(!status.success(), "a config it can't read stops it");
    assert_eq!(std::fs::read_to_string(&config).unwrap(), "name = 5", "and is left as it is");
}
