//! A bounded pool prevents CPU work on the HTTP runtime. Each child sees
//! at most one request at a time and its own one-template cache.
use crate::{
    engine::Engine,
    protocol::{DOCX_LIMIT, Failure, JSON_LIMIT, OUTPUT_LIMIT, Outcome, Request, Result},
};
use std::{
    io::{self, Read, Write},
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::{Child, ChildStdin, ChildStdout, Command},
    sync::Semaphore,
};

pub fn run() -> io::Result<()> {
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    let mut engine = Engine::default();
    loop {
        let mut sizes = [0u8; 8];
        if input.read(&mut sizes[..1])? == 0 {
            return Ok(());
        }
        input.read_exact(&mut sizes[1..])?;
        let header_len = u32::from_be_bytes([sizes[0], sizes[1], sizes[2], sizes[3]]) as usize;
        let source_len = u32::from_be_bytes([sizes[4], sizes[5], sizes[6], sizes[7]]) as usize;
        if header_len > JSON_LIMIT || source_len > DOCX_LIMIT {
            return Err(io::Error::other("invalid frame"));
        }
        let mut header = vec![0; header_len];
        let mut source = vec![0; source_len];
        input.read_exact(&mut header)?;
        input.read_exact(&mut source)?;
        let req: Request = serde_json::from_slice(&header)?;
        let result = engine.execute(&source, req).and_then(|bytes| {
            if bytes.len() > OUTPUT_LIMIT {
                Err(Failure::limit())
            } else {
                Ok(bytes)
            }
        });
        let (body, error) = match result {
            Ok(bytes) => (bytes, None),
            Err(err) => (vec![], Some(err)),
        };
        let meta = serde_json::to_vec(&Outcome {
            length: body.len(),
            error,
        })?;
        output.write_all(&(meta.len() as u32).to_be_bytes())?;
        output.write_all(&meta)?;
        output.write_all(&body)?;
        output.flush()?;
    }
}

struct Worker {
    child: Child,
    stdin: ChildStdin,
    stdout: ChildStdout,
}

impl Worker {
    fn start() -> io::Result<Self> {
        let mut command = Command::new(std::env::current_exe()?);
        command.env_clear();
        for key in [
            "HOME",
            "PATH",
            "TMPDIR",
            "XDG_CACHE_HOME",
            "SystemRoot",
            "WINDIR",
            "LOCALAPPDATA",
            "USERPROFILE",
            "TEMP",
        ] {
            if let Some(value) = std::env::var_os(key) {
                command.env(key, value);
            }
        }
        let mut child = command
            .arg("worker")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("child stdin"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("child stdout"))?;
        Ok(Self {
            child,
            stdin,
            stdout,
        })
    }
    async fn exchange(&mut self, bytes: &[u8], header: &[u8]) -> io::Result<Result<Vec<u8>>> {
        self.stdin.write_u32(header.len() as u32).await?;
        self.stdin.write_u32(bytes.len() as u32).await?;
        self.stdin.write_all(header).await?;
        self.stdin.write_all(bytes).await?;
        self.stdin.flush().await?;
        let len = self.stdout.read_u32().await? as usize;
        if len > JSON_LIMIT {
            return Err(io::Error::other("unexpected header"));
        }
        let mut status = vec![0; len];
        self.stdout.read_exact(&mut status).await?;
        let meta: Outcome = serde_json::from_slice(&status)?;
        if meta.length > OUTPUT_LIMIT {
            return Err(io::Error::other("unexpected payload"));
        }
        let mut body = vec![0; meta.length];
        self.stdout.read_exact(&mut body).await?;
        Ok(match meta.error {
            Some(e) => Err(e),
            None => Ok(body),
        })
    }
}

#[derive(Clone)]
pub struct Pool {
    permits: Arc<Semaphore>,
    idle: Arc<Mutex<Vec<Worker>>>,
    timeout: Duration,
}

impl Pool {
    pub fn size(&self) -> usize {
        self.permits.available_permits()
    }
    pub fn new(count: usize, timeout: Duration) -> Self {
        Self {
            permits: Arc::new(Semaphore::new(count)),
            idle: Arc::new(Mutex::new(Vec::with_capacity(count))),
            timeout,
        }
    }

    pub async fn process(&self, template: &[u8], request: Request) -> Result<Vec<u8>> {
        let _slot = self
            .permits
            .try_acquire()
            .map_err(|_| Failure::new("busy", "All workers are busy. Retry shortly."))?;
        let header =
            serde_json::to_vec(&request).map_err(|_| Failure::invalid("Invalid request."))?;
        if template.len() > DOCX_LIMIT || header.len() > JSON_LIMIT {
            return Err(Failure::limit());
        }
        let mut idle = self.idle.lock().map_err(|_| Failure::internal())?.pop();
        // A worker may have exited between requests. Replace it before writing
        // any job bytes. A failure during an exchange is never retried silently.
        if let Some(w) = &mut idle
            && !matches!(w.child.try_wait(), Ok(None))
        {
            idle = None;
        }
        let mut worker = match idle {
            Some(w) => w,
            None => Worker::start().map_err(|_| Failure::internal())?,
        };
        match tokio::time::timeout(self.timeout, worker.exchange(template, &header)).await {
            Ok(Ok(result)) => {
                // Only a complete request/response frame may re-enter the pool.
                self.idle
                    .lock()
                    .map_err(|_| Failure::internal())?
                    .push(worker);
                result
            }
            failed => {
                let _ = worker.child.kill().await;
                if failed.is_err() {
                    Err(Failure::new("timeout", "Rendering exceeded the deadline."))
                } else {
                    Err(Failure::internal())
                }
            }
        }
    }
}
