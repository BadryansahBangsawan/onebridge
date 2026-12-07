//! A fake S3 endpoint proves the upload path without a real bucket.

use std::{
    io::{Read, Write},
    net::TcpListener,
    sync::mpsc,
    time::Duration,
};

use super::*;

#[tokio::test]
async fn upload_signs_a_put_and_sends_the_snapshot() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
    let addr = listener.local_addr().expect("addr");
    let (tx, rx) = mpsc::channel::<(String, Vec<u8>)>();
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("timeout");
        let mut buffer = Vec::new();
        let mut scratch = [0u8; 4096];
        loop {
            let read = stream.read(&mut scratch).expect("read");
            if read == 0 {
                break;
            }
            buffer.extend_from_slice(&scratch[..read]);
            if let Some(end) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
                let head = String::from_utf8_lossy(&buffer[..end]).to_string();
                let length = head
                    .lines()
                    .find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        name.eq_ignore_ascii_case("content-length")
                            .then(|| value.trim().parse::<usize>().ok())
                            .flatten()
                    })
                    .unwrap_or(0);
                let body_start = end + 4;
                while buffer.len() < body_start + length {
                    let read = stream.read(&mut scratch).expect("body");
                    if read == 0 {
                        break;
                    }
                    buffer.extend_from_slice(&scratch[..read]);
                }
                let body = buffer[body_start..body_start + length].to_vec();
                let _ = tx.send((head, body));
                stream
                    .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\nconnection: close\r\n\r\n")
                    .expect("write");
                return;
            }
        }
    });

    let dir = tempfile::tempdir().expect("tempdir");
    let snapshot = dir.path().join("onebridge-20261207.db");
    std::fs::write(&snapshot, b"snapshot-bytes").expect("snapshot");
    let settings = R2Settings {
        endpoint: format!("http://{addr}"),
        bucket: "owner-backups".to_string(),
        access_key_id: "AKIDEXAMPLE".to_string(),
        secret_access_key: "SECRETEXAMPLE".to_string(),
        prefix: "onebridge".to_string(),
    };
    upload(&settings, &snapshot).await.expect("upload");

    let (head, body) = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("the fake S3 got a request");
    let first = head.lines().next().unwrap_or_default();
    assert_eq!(
        first,
        "PUT /owner-backups/onebridge/onebridge-20261207.db HTTP/1.1",
        "{head}"
    );
    let lower = head.to_ascii_lowercase();
    assert!(
        lower.contains("authorization: aws4-hmac-sha256 credential=akidexample/"),
        "{head}"
    );
    assert!(
        lower.contains("x-amz-content-sha256: unsigned-payload"),
        "{head}"
    );
    assert_eq!(body, b"snapshot-bytes");
}

#[tokio::test]
async fn a_refused_upload_is_an_error_for_the_backup_job() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
    let addr = listener.local_addr().expect("addr");
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        let mut scratch = [0u8; 4096];
        let _ = stream.read(&mut scratch);
        let _ = stream.write_all(
            b"HTTP/1.1 403 Forbidden\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
        );
    });
    let dir = tempfile::tempdir().expect("tempdir");
    let snapshot = dir.path().join("onebridge-20261207.db");
    std::fs::write(&snapshot, b"snapshot-bytes").expect("snapshot");
    let settings = R2Settings {
        endpoint: format!("http://{addr}"),
        bucket: "owner-backups".to_string(),
        access_key_id: "AKIDEXAMPLE".to_string(),
        secret_access_key: "SECRETEXAMPLE".to_string(),
        prefix: String::new(),
    };
    let error = upload(&settings, &snapshot).await.expect_err("403 is an error");
    assert!(error.contains("403"), "{error}");
}
