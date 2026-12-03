use bollard::Docker;
use bollard::query_parameters::LogsOptions;
use futures_util::StreamExt;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::task::JoinHandle;

const MAX_LINE_BYTES: usize = 4096;
// Let logs already in transit reach the buffer after Docker emits die.
const EXIT_DRAIN: Duration = Duration::from_millis(250);

pub struct LogCapture {
    tail: Arc<Mutex<LogTail>>,
    task: JoinHandle<()>,
}

impl LogCapture {
    pub fn start(docker: &Docker, id: &str, lines: usize) -> Self {
        let tail = Arc::new(Mutex::new(LogTail::new(lines)));
        let task = listen(docker, id, lines, &tail);
        Self { tail, task }
    }

    pub fn restart_if_finished(&mut self, docker: &Docker, id: &str, lines: usize) {
        if self.task.is_finished() {
            self.task = listen(docker, id, lines, &self.tail);
        }
    }

    pub async fn finish(mut self) -> Vec<String> {
        let _ = tokio::time::timeout(EXIT_DRAIN, &mut self.task).await;
        self.task.abort();
        self.tail.lock().expect("log tail lock").take()
    }
}

impl Drop for LogCapture {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn listen(docker: &Docker, id: &str, lines: usize, tail: &Arc<Mutex<LogTail>>) -> JoinHandle<()> {
    let docker = docker.clone();
    let id = id.to_owned();
    let buffer = Arc::clone(tail);
    tokio::spawn(async move {
        let options = LogsOptions {
            follow: true,
            stdout: true,
            stderr: true,
            tail: lines.to_string(),
            ..Default::default()
        };
        let mut stream = docker.logs(&id, Some(options)).boxed();
        let mut first_chunk = true;
        while let Some(Ok(output)) = stream.next().await {
            let bytes = output.as_ref();
            if bytes.is_empty() {
                continue;
            }
            let mut tail = buffer.lock().expect("log tail lock");
            if first_chunk {
                // A reopened stream starts with Docker's current tail. Keep the
                // cached tail until the new stream actually supplies data.
                *tail = LogTail::new(lines);
                first_chunk = false;
            }
            tail.push(bytes);
        }
    })
}

struct LogTail {
    lines: VecDeque<String>,
    pending: Vec<u8>,
    limit: usize,
}

impl LogTail {
    fn new(limit: usize) -> Self {
        Self { lines: VecDeque::new(), pending: Vec::new(), limit }
    }

    fn push(&mut self, bytes: &[u8]) {
        for part in bytes.split_inclusive(|&byte| byte == b'\n') {
            let complete = part.ends_with(b"\n");
            let content = if complete { &part[..part.len() - 1] } else { part };
            let remaining = MAX_LINE_BYTES - self.pending.len();
            self.pending.extend_from_slice(&content[..content.len().min(remaining)]);
            if complete {
                if self.pending.last() == Some(&b'\r') {
                    self.pending.pop();
                }
                self.push_line();
            }
        }
    }

    fn push_line(&mut self) {
        if self.limit > 0 {
            if self.lines.len() == self.limit {
                self.lines.pop_front();
            }
            let content = String::from_utf8_lossy(&self.pending);
            let mut end = content.len().min(MAX_LINE_BYTES);
            while !content.is_char_boundary(end) {
                end -= 1;
            }
            self.lines.push_back(content[..end].to_owned());
        }
        self.pending.clear();
    }

    fn take(&mut self) -> Vec<String> {
        if !self.pending.is_empty() {
            self.push_line();
        }
        self.lines.drain(..).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_tail_across_chunks_and_line_endings() {
        let mut tail = LogTail::new(3);
        tail.push(b"old\nfirst\r");
        tail.push(b"\n\nlast wo");
        tail.push(b"rds");
        assert_eq!(tail.take(), ["first", "", "last words"]);
    }

    #[test]
    fn caps_long_lines_without_losing_the_next_line() {
        let mut tail = LogTail::new(2);
        tail.push(&vec![b'x'; MAX_LINE_BYTES * 2]);
        tail.push(b"\nlast words\n");
        assert_eq!(tail.take(), ["x".repeat(MAX_LINE_BYTES), "last words".into()]);
    }

    #[test]
    fn caps_the_decoded_line_at_a_character_boundary() {
        let mut tail = LogTail::new(1);
        let prefix = "x".repeat(MAX_LINE_BYTES - 1);
        tail.push(format!("{prefix}é\n").as_bytes());
        assert_eq!(tail.take(), [prefix]);
    }
}
