//! The real server in its own process, so its processor time and memory are
//! not mixed with those of the clients that load it. Linux only: it reads
//! `/proc`.

use std::time::Duration;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};

/// What Linux counts processor time in: USER_HZ, 100 on every platform.
const TICKS_PER_SECOND: f64 = 100.0;

pub struct Server {
    pub url: String,
    process: Child,
}

impl Server {
    pub async fn start() -> Self {
        let mut process = Command::new(env!("CARGO_BIN_EXE_blindrtc-server"))
            .env("BLINDRTC_LISTEN", "127.0.0.1:0")
            .env("BLINDRTC_MEDIA_ADDRESS", "127.0.0.1:0")
            .env_remove("BLINDRTC_SFU_MEMBERS")
            .env_remove("BLINDRTC_ICE_SERVERS")
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .expect("the server starts");
        let mut lines = BufReader::new(process.stderr.take().unwrap()).lines();
        let line = lines.next_line().await.unwrap().expect("it says where");
        let url = line
            .split_whitespace()
            .find(|word| word.starts_with("ws://"))
            .expect("it says its address")
            .trim_end_matches(',')
            .to_owned();
        tokio::spawn(async move { while let Ok(Some(_)) = lines.next_line().await {} });
        Self { url, process }
    }

    pub fn cpu(&self) -> Duration {
        let stat = self.proc("stat");
        let fields: Vec<&str> = stat
            .rsplit_once(')')
            .unwrap()
            .1
            .split_whitespace()
            .collect();
        let ticks: u64 = fields[11].parse::<u64>().unwrap() + fields[12].parse::<u64>().unwrap();
        Duration::from_secs_f64(ticks as f64 / TICKS_PER_SECOND)
    }

    pub fn memory_mib(&self) -> u64 {
        self.status("VmRSS:") / 1024
    }

    #[allow(dead_code)]
    pub fn peak_memory_mib(&self) -> u64 {
        self.status("VmHWM:") / 1024
    }

    fn status(&self, name: &str) -> u64 {
        self.proc("status")
            .lines()
            .find_map(|line| line.strip_prefix(name))
            .and_then(|rest| rest.split_whitespace().next()?.parse().ok())
            .unwrap()
    }

    fn proc(&self, file: &str) -> String {
        let id = self.process.id().expect("the server is still running");
        std::fs::read_to_string(format!("/proc/{id}/{file}")).unwrap()
    }
}
