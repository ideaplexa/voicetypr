use super::*;
use std::path::Path;
use std::time::Duration;

use tokio::fs;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

pub(crate) const TEST_FILES: [ModelFile; 3] = [
    ModelFile {
        name: "encoder-model.int8.onnx",
        size: 3,
        sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
    },
    ModelFile {
        name: "decoder_joint-model.int8.onnx",
        size: 3,
        sha256: "cb8379ac2098aa165029e3938a51da0bcecfc008fd6795f401178647f96c5b34",
    },
    ModelFile {
        name: "vocab.txt",
        size: 3,
        sha256: "50ae61e841fac4e8f9e40baf2ad36ec868922ea48368c18f9535e47db56dd7fb",
    },
];

pub(crate) async fn write_complete_test_model(path: &Path) {
    fs::create_dir_all(path).await.unwrap();
    for (name, bytes) in [
        ("encoder-model.int8.onnx", b"abc".as_slice()),
        ("decoder_joint-model.int8.onnx", b"def".as_slice()),
        ("vocab.txt", b"ghi".as_slice()),
    ] {
        fs::write(path.join(name), bytes).await.unwrap();
    }
    fs::write(path.join(MARKER), "test-revision").await.unwrap();
}

pub(crate) async fn server(fail: Option<(&'static str, u16)>, stall: bool) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut request = [0u8; 2048];
                let count = socket.read(&mut request).await.unwrap_or(0);
                let request = String::from_utf8_lossy(&request[..count]);
                let name = request.split_whitespace().nth(1).unwrap_or("");
                let (status, body) =
                    if let Some((_, status)) = fail.filter(|(failed, _)| name.ends_with(failed)) {
                        (status, b"error".as_slice())
                    } else if name.contains("/old/") {
                        (200, b"ol".as_slice())
                    } else if name.ends_with("encoder-model.int8.onnx") {
                        (200, b"abc".as_slice())
                    } else if name.ends_with("decoder_joint-model.int8.onnx") {
                        (200, b"def".as_slice())
                    } else {
                        (200, b"ghi".as_slice())
                    };
                let header = format!(
                    "HTTP/1.1 {status} OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                if socket.write_all(header.as_bytes()).await.is_err() {
                    return;
                }
                if stall {
                    tokio::time::sleep(Duration::from_secs(2)).await;
                } else {
                    let _ = socket.write_all(body).await;
                }
            });
        }
    });
    url
}
