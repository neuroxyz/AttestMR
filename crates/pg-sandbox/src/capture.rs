//! Bounded capture of a stream: keeps the head and the tail, because test
//! runners print the summary that matters at the end.

use std::collections::VecDeque;

use tokio::io::{AsyncRead, AsyncReadExt};

#[derive(Debug)]
pub(crate) struct Captured {
    pub text: String,
    pub truncated: bool,
}

pub(crate) async fn capture<R: AsyncRead + Unpin>(
    mut reader: R,
    limit: usize,
) -> std::io::Result<Captured> {
    let head_cap = limit / 2;
    let tail_cap = limit - head_cap;
    let mut head = Vec::with_capacity(head_cap.min(64 * 1024));
    let mut tail: VecDeque<u8> = VecDeque::new();
    let mut dropped: usize = 0;
    let mut buf = [0u8; 8192];
    loop {
        // Keep draining even past the limit, or the child would block on a full pipe.
        let n = reader.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        let mut chunk = &buf[..n];
        if head.len() < head_cap {
            let take = (head_cap - head.len()).min(chunk.len());
            head.extend_from_slice(&chunk[..take]);
            chunk = &chunk[take..];
        }
        tail.extend(chunk);
        while tail.len() > tail_cap {
            tail.pop_front();
            dropped += 1;
        }
    }
    let mut text = String::from_utf8_lossy(&head).into_owned();
    if dropped > 0 {
        text.push_str(&format!("\n[... {dropped} bytes truncated ...]\n"));
    }
    let tail: Vec<u8> = tail.into_iter().collect();
    text.push_str(&String::from_utf8_lossy(&tail));
    Ok(Captured {
        text,
        truncated: dropped > 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn short_output_is_kept_whole() {
        let c = capture(&b"hello"[..], 100).await.unwrap();
        assert_eq!(c.text, "hello");
        assert!(!c.truncated);
    }

    #[tokio::test]
    async fn long_output_keeps_head_and_tail() {
        let data: Vec<u8> = (0..10_000).map(|i| b'a' + (i % 26) as u8).collect();
        let c = capture(&data[..], 100).await.unwrap();
        assert!(c.truncated);
        assert!(c
            .text
            .starts_with(std::str::from_utf8(&data[..50]).unwrap()));
        assert!(c
            .text
            .ends_with(std::str::from_utf8(&data[data.len() - 50..]).unwrap()));
        assert!(c.text.contains("9900 bytes truncated"));
    }
}
