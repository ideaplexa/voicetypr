use super::Error;
use rand::{rngs::OsRng, RngCore};
use reqwest::{redirect::Policy, Client};
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Value};
use std::io::Write;
use std::net::{Ipv4Addr, SocketAddrV4};
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;
use tempfile::NamedTempFile;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::process::{Child, ChildStderr, Command};
use tokio::task::JoinHandle;

const CONTEXT_TOKENS: usize = 2048;
const MAX_REPLY_TOKENS: usize = 1024;
const MAX_INPUT_BYTES: usize = 16 * 1024;
const MAX_RESPONSE_BYTES: usize = 128 * 1024;
const STARTUP_LOG_BYTES: u64 = 256 * 1024;
const END_OF_TEXT: u32 = 2;
const IM_END: u32 = 7;
const ALIAS: &str = "r3";

pub(super) struct Server {
    child: Child,
    key: String,
    key_file: Option<NamedTempFile>,
    client: Client,
    endpoint: Option<SocketAddrV4>,
    stderr: Option<ChildStderr>,
    drain: Option<JoinHandle<()>>,
}

fn client() -> Result<Client, Error> {
    Client::builder()
        .no_proxy()
        .redirect(Policy::none())
        .connect_timeout(Duration::from_secs(2))
        .build()
        .map_err(|_| Error::Start)
}

pub(super) fn command(helper: &Path, model: &Path, key_file: &Path) -> Command {
    let mut command = Command::new(helper);
    command
        .env_clear()
        .args(["--host", "127.0.0.1", "--port", "0", "--api-key-file"])
        .arg(key_file)
        .args(["--offline", "--no-webui", "--no-slots", "--model"])
        .arg(model)
        .args([
            "--alias",
            ALIAS,
            "--ctx-size",
            "2048",
            "--parallel",
            "1",
            "--threads",
            "4",
            "--threads-batch",
            "4",
            "--no-context-shift",
            "--log-verbosity",
            "3",
            "--log-colors",
            "off",
            "--no-log-prefix",
            "--gpu-layers",
        ])
        .arg(if cfg!(target_os = "macos") {
            "all"
        } else {
            "0"
        })
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if cfg!(target_os = "windows") {
        command.args(["--device", "none", "--no-kv-offload", "--no-op-offload"]);
    }
    #[cfg(target_os = "windows")]
    {
        if let Some(root) = std::env::var_os("SystemRoot") {
            command.env("SystemRoot", root);
        }
        command.creation_flags(0x0800_0000);
    }
    command
}

pub(super) fn socket_from_startup(line: &str) -> Option<SocketAddrV4> {
    let port = line
        .trim_end()
        .strip_prefix("srv  server_on_li: listening on http://127.0.0.1:")?
        .parse::<u16>()
        .ok()
        .filter(|&p| p != 0)?;
    Some(SocketAddrV4::new(Ipv4Addr::LOCALHOST, port))
}

impl Server {
    #[cfg(test)]
    pub(super) fn test_server(child: Child, endpoint: SocketAddrV4, key: String) -> Self {
        Self {
            child,
            key,
            key_file: None,
            client: client().unwrap(),
            endpoint: Some(endpoint),
            stderr: None,
            drain: None,
        }
    }

    pub(super) fn spawn(helper: &Path, model: &Path) -> Result<Self, Error> {
        let client = client()?;
        let mut bytes = [0; 32];
        OsRng.try_fill_bytes(&mut bytes).map_err(|_| Error::Start)?;
        let key = hex::encode(bytes);
        let mut key_file = NamedTempFile::new().map_err(|_| Error::Start)?;
        writeln!(&mut key_file, "{key}").map_err(|_| Error::Start)?;
        let mut child = command(helper, model, key_file.path())
            .spawn()
            .map_err(|_| Error::Start)?;
        let stderr = child.stderr.take();
        Ok(Self {
            child,
            key,
            key_file: Some(key_file),
            client,
            endpoint: None,
            stderr,
            drain: None,
        })
    }

    pub(super) async fn ready(&mut self) -> Result<(), Error> {
        let mut stderr = self.stderr.take().ok_or(Error::Start)?;
        let mut reader = BufReader::new((&mut stderr).take(STARTUP_LOG_BYTES));
        let mut line = Vec::new();
        self.endpoint = loop {
            line.clear();
            if reader
                .read_until(b'\n', &mut line)
                .await
                .map_err(|_| Error::Start)?
                == 0
            {
                return Err(Error::Start);
            }
            if let Some(socket) = std::str::from_utf8(&line)
                .ok()
                .and_then(socket_from_startup)
            {
                break Some(socket);
            }
        };
        self.key_file.take();
        self.drain = Some(tokio::spawn(async move {
            let _ = tokio::io::copy(&mut stderr, &mut tokio::io::sink()).await;
        }));
        let response = self
            .client
            .get(self.url("/v1/models")?)
            .bearer_auth(&self.key)
            .send()
            .await
            .map_err(|_| Error::Start)?;
        if !response.status().is_success() {
            return Err(Error::Start);
        }
        Ok(())
    }

    fn url(&self, route: &str) -> Result<String, Error> {
        let socket = self.endpoint.ok_or(Error::Start)?;
        if !socket.ip().is_loopback() {
            return Err(Error::Start);
        }
        Ok(format!("http://{socket}{route}"))
    }

    async fn post<T: DeserializeOwned>(&self, route: &str, body: Value) -> Result<T, Error> {
        let mut response = self
            .client
            .post(self.url(route)?)
            .bearer_auth(&self.key)
            .json(&body)
            .send()
            .await
            .map_err(|_| Error::Response)?;
        if !response.status().is_success()
            || response
                .content_length()
                .is_some_and(|len| len > MAX_RESPONSE_BYTES as u64)
        {
            return Err(Error::Response);
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| Error::Response)? {
            if bytes.len().saturating_add(chunk.len()) > MAX_RESPONSE_BYTES {
                return Err(Error::Response);
            }
            bytes.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&bytes).map_err(|_| Error::Response)
    }

    pub(super) async fn complete(&self, system: &str, input: &str) -> Result<String, Error> {
        #[derive(Deserialize)]
        struct Template {
            prompt: String,
        }
        #[derive(Deserialize)]
        struct Tokens {
            tokens: Vec<u32>,
        }
        #[derive(Deserialize)]
        struct Generated {
            content: String,
            tokens: Vec<u32>,
            stop_type: String,
            truncated: bool,
        }

        if system.len().saturating_add(input.len()) > MAX_INPUT_BYTES {
            return Err(Error::InputLimit);
        }
        let rendered: Template = self.post("/apply-template", json!({
            "messages": [{"role": "system", "content": system}, {"role": "user", "content": input}]
        })).await?;
        let prompt: Tokens = self
            .post(
                "/tokenize",
                json!({
                    "content": rendered.prompt, "add_special": true, "parse_special": true
                }),
            )
            .await?;
        if prompt.tokens.is_empty() || prompt.tokens.len() >= CONTEXT_TOKENS {
            return Err(Error::InputLimit);
        }
        let cap = MAX_REPLY_TOKENS.min(CONTEXT_TOKENS - prompt.tokens.len());
        let generated: Generated = self
            .post(
                "/completion",
                json!({
                    "prompt": prompt.tokens, "stream": false, "return_tokens": true,
                    "response_fields": ["content", "tokens", "stop_type", "truncated"],
                    "n_predict": cap, "cache_prompt": false, "seed": 34, "temperature": 0.2,
                    "top_k": 0, "top_p": 1, "min_p": 0, "repeat_penalty": 1,
                    "presence_penalty": 0, "frequency_penalty": 0,
                    "logit_bias": {"2": false}, "ignore_eos": false, "stop": []
                }),
            )
            .await?;
        if generated.truncated
            || generated.stop_type != "eos"
            || generated.tokens.last() != Some(&IM_END)
            || generated.tokens.contains(&END_OF_TEXT)
            || generated.content.trim().is_empty()
        {
            return Err(Error::Response);
        }
        Ok(generated.content)
    }

    pub(super) async fn reap(mut self) {
        let _ = self.child.start_kill();
        let _ = tokio::time::timeout(Duration::from_secs(2), self.child.wait()).await;
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        if let Some(drain) = self.drain.take() {
            drain.abort();
        }
    }
}
