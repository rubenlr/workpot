//! A home directory of its own for each test, and the services that run in it.
#![allow(dead_code, reason = "each test file uses a part of this")]

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use tempfile::TempDir;
use workpot_service::protocol::Hello;
use workpot_service::{Client, ClientError, ServiceLock};

/// Far more than anything here takes; reached only when something hangs.
pub const HANG: Duration = Duration::from_secs(30);

/// Home directory, socket and service of one test.
///
/// Commands start a service that outlives them. It ends when this is dropped, also when the test
/// fails.
pub struct Home {
    directory: TempDir,
}

/// The socket for a home directory of a test.
pub fn socket_in(home: &Path) -> PathBuf {
    home.join("w.sock")
}

impl Home {
    /// Under `/tmp`, because macOS temp paths are too long for a socket.
    pub fn new() -> Self {
        let directory = tempfile::Builder::new()
            .prefix("wp")
            .tempdir_in("/tmp")
            .expect("tempdir");
        Self { directory }
    }

    pub fn path(&self) -> &Path {
        self.directory.path()
    }

    pub fn socket(&self) -> PathBuf {
        socket_in(self.path())
    }

    pub fn command(&self, args: &[&str]) -> Command {
        let home = self.path();
        let mut command = Command::new(env!("CARGO_BIN_EXE_workpot"));
        command
            .args(args)
            .env("HOME", home)
            .env("XDG_CONFIG_HOME", home.join(".config"))
            .env("XDG_DATA_HOME", home.join(".local/share"))
            .env("WORKPOT_SOCKET", self.socket())
            // Without a folder there, no `gh` and `glab` are found, not even the real ones.
            .env("WORKPOT_CLI_DIR", home.join("cli"))
            .env_remove("RUST_LOG")
            .stdin(Stdio::null());
        command
    }

    pub fn data_dir(&self) -> PathBuf {
        let home = self.path();
        if cfg!(target_os = "macos") {
            home.join("Library/Application Support/workpot")
        } else {
            home.join(".local/share/workpot")
        }
    }

    pub fn lock_is_held(&self) -> bool {
        ServiceLock::is_held(&self.data_dir().join("workpot.lock")).expect("lock")
    }

    pub fn config_file(&self) -> PathBuf {
        self.path().join(".config/workpot/config.toml")
    }

    /// What services that commands have started say.
    pub fn service_log(&self) -> String {
        fs::read_to_string(self.data_dir().join("service.log")).expect("service.log")
    }

    pub fn output(&self, args: &[&str]) -> Output {
        output(self.command(args))
    }

    pub fn spawn(&self, args: &[&str]) -> Service {
        let child = self
            .command(args)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("start workpot");
        Service { child }
    }

    pub fn start(&self) -> Service {
        let mut service = self.spawn(&["serve"]);
        let hello = self.wait_for_service(service.pid());
        assert_eq!(hello.pid, service.pid());
        assert!(service.is_running());
        service
    }

    pub fn hello(&self) -> Result<Hello, ClientError> {
        Client::connect(&self.socket())?.hello()
    }

    pub fn wait_for_service(&self, pid: u32) -> Hello {
        let mut last = None;
        wait_for("the service to answer", || {
            last = self.hello().ok().filter(|hello| hello.pid == pid);
            last.is_some()
        });
        last.expect("hello")
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        if !self.data_dir().exists() {
            return;
        }
        // Reaches services that are starting or stopping as well.
        let stopped = self.output(&["serve", "--stop"]);
        if stopped.status.success() {
            return;
        }
        let left = self.hello().map(|hello| hello.pid);
        if let Ok(pid) = left {
            kill("KILL", pid);
        }
        if !std::thread::panicking() {
            panic!("could not stop the service {left:?}: {stopped:?}");
        }
    }
}

/// Killed when dropped, so that a failing test leaves no process behind.
pub struct Service {
    pub child: Child,
}

impl Service {
    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    pub fn is_running(&mut self) -> bool {
        self.child.try_wait().expect("status").is_none()
    }

    pub fn signal(&self, name: &str) {
        assert!(kill(name, self.pid()));
    }

    pub fn wait(&mut self) -> ExitStatus {
        let mut status = None;
        wait_for("the service to end", || {
            status = self.child.try_wait().expect("status");
            status.is_some()
        });
        status.expect("status")
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        // Both fail only when the process has ended already.
        self.child.kill().ok();
        self.child.wait().ok();
    }
}

/// Whether there was a process to send the signal to.
pub fn kill(signal: &str, pid: u32) -> bool {
    let status = Command::new("kill")
        .args(["-s", signal, &pid.to_string()])
        .stderr(Stdio::null())
        .status();
    status.expect("kill").success()
}

/// Like [`Command::output`], but a command that hangs is killed and fails the test. For
/// commands that print less than a pipe holds.
pub fn output(mut command: Command) -> Output {
    let child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start workpot");
    let mut service = Service { child };
    let status = service.wait();
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    let child = &mut service.child;
    let pipes = (child.stdout.take(), child.stderr.take());
    pipes
        .0
        .expect("stdout")
        .read_to_end(&mut stdout)
        .expect("stdout");
    pipes
        .1
        .expect("stderr")
        .read_to_end(&mut stderr)
        .expect("stderr");
    Output {
        status,
        stdout,
        stderr,
    }
}

pub fn write_script(path: &Path, script: &str) {
    fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
    fs::write(path, script).expect("script");
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("chmod");
}

/// A service that gives each connection its answers, one for each request, and then hangs up.
pub fn answer_clients(home: &Home, clients: Vec<Vec<&'static str>>) -> JoinHandle<()> {
    let listener = UnixListener::bind(home.socket()).expect("bind");
    listener.set_nonblocking(true).expect("nonblocking");
    std::thread::spawn(move || {
        for answers in clients {
            let mut accepted = None;
            wait_for("a client", || {
                accepted = listener.accept().ok();
                accepted.is_some()
            });
            let (mut client, _) = accepted.expect("client");
            client.set_nonblocking(false).expect("blocking");
            let mut requests = BufReader::new(client.try_clone().expect("clone"));
            for answer in answers {
                requests.read_line(&mut String::new()).expect("request");
                writeln!(client, "{answer}").expect("answer");
            }
        }
    })
}

pub fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + HANG;
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}
