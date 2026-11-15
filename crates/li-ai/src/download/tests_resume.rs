use super::tests_cancel::{directory, read_head, server, sha};
use super::*;
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc;
use std::thread;

type Handler = Box<dyn FnOnce(TcpStream, String) + Send>;

/// Serves one handler per connection, in order, on one address.
fn serve(handlers: Vec<Handler>) -> (String, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();
    allow_test_host(&address);
    let worker = thread::spawn(move || {
        for handler in handlers {
            let (mut stream, _) = listener.accept().unwrap();
            let request = read_head(&mut stream);
            handler(stream, request.to_ascii_lowercase());
        }
    });
    (format!("http://{address}/model"), worker)
}

fn dropped_after_four_bytes() -> Handler {
    Box::new(|mut stream, _| {
        stream.write_all(b"HTTP/1.1 200 OK\r\nETag: \"v1\"\r\nContent-Length: 10\r\nConnection: close\r\n\r\nabcd").unwrap();
    })
}

fn names(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    v.sort();
    v
}

#[test]
fn a_dropped_connection_resumes_with_a_range_request() {
    let (url, server) = serve(vec![
        dropped_after_four_bytes(),
        Box::new(|mut stream, request| {
            assert!(request.contains("range: bytes=4-"), "{request}");
            assert!(request.contains("if-range: \"v1\""), "{request}");
            stream
                .write_all(
                    b"HTTP/1.1 206 Partial Content\r\nETag: \"v1\"\r\nContent-Range: bytes 4-9/10\r\nContent-Length: 6\r\nConnection: close\r\n\r\nefghij",
                )
                .unwrap();
        }),
    ]);
    let dir = directory();
    let dest = dir.join("weights.bin");
    let last = std::cell::Cell::new(0);
    download_file(&url, &dest, 10, &sha(b"abcdefghij"), &JobControl::new(), &|n| last.set(n)).unwrap();
    server.join().unwrap();
    assert_eq!(std::fs::read(&dest).unwrap(), b"abcdefghij");
    assert_eq!(last.get(), 10);
    assert_eq!(names(&dir), ["weights.bin"]);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_server_that_ignores_the_range_restarts_from_zero() {
    let (url, server) = serve(vec![
        dropped_after_four_bytes(),
        Box::new(|mut stream, request| {
            assert!(request.contains("range: bytes=4-"), "{request}");
            stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\nConnection: close\r\n\r\nabcdefghij").unwrap();
        }),
    ]);
    let dir = directory();
    let dest = dir.join("weights.bin");
    download_file(&url, &dest, 10, &sha(b"abcdefghij"), &JobControl::new(), &|_| {}).unwrap();
    server.join().unwrap();
    assert_eq!(std::fs::read(&dest).unwrap(), b"abcdefghij");
    assert_eq!(names(&dir), ["weights.bin"]);
    std::fs::remove_dir_all(dir).unwrap();
}

/// A download whose process was killed leaves its partial file and progress record; the next
/// download of the same file continues from there, and a record for other content is ignored.
#[test]
fn a_partial_left_by_a_killed_download_is_resumed() {
    for matching in [true, false] {
        let expected_sha = if matching { sha(b"abcdefghij") } else { "0".repeat(64) };
        let dir = directory();
        std::fs::write(dir.join(".weights.bin.local-image.part"), b"abcdWRONG").unwrap();
        let state = serde_json::json!({"sha256": expected_sha, "bytes": 10, "done": 4, "etag": "\"v1\""});
        std::fs::write(dir.join(".weights.bin.local-image.part.json"), state.to_string()).unwrap();
        let (url, server) = server(move |mut stream, request| {
            let request = request.to_ascii_lowercase();
            if matching {
                assert!(request.contains("range: bytes=4-"), "{request}");
                stream
                    .write_all(b"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 4-9/10\r\nContent-Length: 6\r\nConnection: close\r\n\r\nefghij")
                    .unwrap();
            } else {
                assert!(!request.contains("range:"), "{request}");
                stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\nConnection: close\r\n\r\nabcdefghij").unwrap();
            }
        });
        let dest = dir.join("weights.bin");
        download_file(&url, &dest, 10, &sha(b"abcdefghij"), &JobControl::new(), &|_| {}).unwrap();
        server.join().unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), b"abcdefghij");
        assert_eq!(names(&dir), ["weights.bin"]);
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn a_second_download_of_the_same_target_is_refused_while_the_first_runs() {
    let (release, held) = mpsc::channel::<()>();
    let (url, server) = server(move |mut stream, _| {
        stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\nConnection: close\r\n\r\nabc").unwrap();
        let _ = held.recv_timeout(Duration::from_secs(4));
    });
    let dir = directory();
    let dest = dir.join("weights.bin");
    let ctl = JobControl::new();
    let (progress, first) = mpsc::sync_channel(1);
    let (control, target) = (ctl.clone(), dest.clone());
    let worker = thread::spawn(move || {
        download_file(&url, &target, 10, &sha(b"abcdefghij"), &control, &|n| {
            let _ = progress.try_send(n);
        })
    });
    assert!(first.recv_timeout(Duration::from_secs(3)).unwrap() > 0);
    allow_test_host("127.0.0.1:1");
    let second = download_file("http://127.0.0.1:1/model", &dest, 10, &sha(b"abcdefghij"), &JobControl::new(), &|_| {});
    let message = second.unwrap_err().to_string();
    assert!(message.contains("already being downloaded"), "{message}");
    ctl.cancel();
    assert!(worker.join().unwrap().unwrap_err().is::<Cancelled>());
    release.send(()).unwrap();
    server.join().unwrap();
    assert!(names(&dir).is_empty(), "{:?}", names(&dir));
    std::fs::remove_dir_all(dir).unwrap();
}

/// Pause stops a download and keeps its bytes; the next download of the file continues there.
#[test]
fn a_paused_download_keeps_its_bytes_and_the_next_one_continues() {
    let (release, held) = mpsc::channel::<()>();
    let (url, server) = serve(vec![
        Box::new(move |mut stream, _| {
            stream.write_all(b"HTTP/1.1 200 OK\r\nETag: \"v1\"\r\nContent-Length: 10\r\nConnection: close\r\n\r\nabcd").unwrap();
            held.recv_timeout(Duration::from_secs(4)).ok();
        }),
        Box::new(|mut stream, request| {
            assert!(request.contains("range: bytes=4-"), "{request}");
            stream
                .write_all(
                    b"HTTP/1.1 206 Partial Content\r\nETag: \"v1\"\r\nContent-Range: bytes 4-9/10\r\nContent-Length: 6\r\nConnection: close\r\n\r\nefghij",
                )
                .unwrap();
        }),
    ]);
    let dir = directory();
    let dest = dir.join("weights.bin");
    let ctl = JobControl::new();
    let (control, target, address) = (ctl.clone(), dest.clone(), url.clone());
    let (progress, got) = mpsc::sync_channel(1);
    let worker = thread::spawn(move || {
        download_file(&address, &target, 10, &sha(b"abcdefghij"), &control, &|n| {
            progress.try_send(n).ok();
        })
    });
    assert_eq!(got.recv_timeout(Duration::from_secs(3)).unwrap(), 4);
    ctl.pause();
    assert!(worker.join().unwrap().unwrap_err().is::<Cancelled>());
    release.send(()).unwrap();
    assert_eq!(names(&dir), [".weights.bin.local-image.part", ".weights.bin.local-image.part.json"]);
    let last = std::cell::Cell::new(0);
    download_file(&url, &dest, 10, &sha(b"abcdefghij"), &JobControl::new(), &|n| last.set(n)).unwrap();
    server.join().unwrap();
    assert_eq!(std::fs::read(&dest).unwrap(), b"abcdefghij");
    assert_eq!(last.get(), 10);
    assert_eq!(names(&dir), ["weights.bin"]);
    std::fs::remove_dir_all(dir).unwrap();
}

/// Cancelling a paused download throws away what it kept, and nothing else in the folder.
#[test]
fn discarding_a_paused_download_removes_its_partial_and_record() {
    let dir = directory();
    std::fs::write(dir.join(".weights.bin.local-image.part"), b"abcd").unwrap();
    std::fs::write(dir.join(".weights.bin.local-image.part.json"), b"{}").unwrap();
    std::fs::write(dir.join("other.bin"), b"keep").unwrap();
    discard_partial(&dir.join("weights.bin")).unwrap();
    assert_eq!(names(&dir), ["other.bin"]);
    discard_partial(&dir.join("weights.bin")).unwrap();
    std::fs::remove_dir_all(dir).unwrap();
}
