use super::*;
use axum::{
    Router,
    body::Bytes,
    http::{HeaderMap, StatusCode, Uri},
};
use std::sync::atomic::AtomicBool;

fn command(id: &str, verb: &str, args: Value) -> Command {
    let row = json!({"profile":"sample","verb":verb,"args":args,"sites":["browser.invalid"]});
    Command::parse(id, &row, Instant::now())
}

#[test]
fn managed_keys_upload_and_stale_refs() {
    let mut windows = Windows::default();
    let mut run = |verb, args| windows.execute(&command("sample", verb, args));
    run("open", json!({"url":"https://browser.invalid/"}));
    assert_eq!(run("download", Value::Null)["error"], "no_download");
    let upload = json!({"ref":" E4 ","data":"c2FtcGxl","name":"../.note.txt"});
    assert_eq!(run("upload", upload.clone())["error"], "stale_ref");
    run("read", Value::Null);
    assert_eq!(run("upload", upload)["ok"], true);
    let wrong = json!({"ref":"e1","name":"demo","data":"ZGVtbw=="});
    assert_eq!(run("upload", wrong)["error"], "no_field");
    let unknown = json!({"ref":"e4","name":"demo","data":"YQ=="});
    assert_eq!(run("upload", unknown)["error"], "bad_request");
    run("type", json!({"ref":"1","text":"demo"}));
    run("input_key", json!({"key":"command+A"}));
    run("input_type", json!({"text":""}));
    run("press", json!({"key":"Shift++"}));
    run("press", json!({"key":"option+b"}));
    assert_eq!(
        run("press", json!({"key":"Super+x"}))["error"],
        "bad_request"
    );
    let read = run("read", Value::Null);
    let text = read["text"].as_str().unwrap();
    assert!(text.contains("\"+b\"") && text.contains("\"note.txt\""));
    assert!(!text.contains("c2FtcGxl"));
}

#[tokio::test]
async fn transfer_precedes_report_and_stays_out_of_retries() -> anyhow::Result<()> {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let first = Arc::new(AtomicBool::new(true));
    let app = Router::new().fallback(move |uri: Uri, headers: HeaderMap, data: Bytes| {
        let retry = first.clone();
        let tx = tx.clone();
        async move {
            let status = if uri.path().ends_with("/bad/file") {
                StatusCode::BAD_REQUEST
            } else if uri.path().ends_with("/report") && retry.swap(false, Ordering::Relaxed) {
                StatusCode::SERVICE_UNAVAILABLE
            } else {
                StatusCode::OK
            };
            tx.send((uri, headers, data)).unwrap();
            (status, axum::Json(json!({})))
        }
    });
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let hub = Hub::new(&format!("http://{}", socket.local_addr()?))?;
    let server = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
    let mut windows = Windows::default();
    let args = json!({"url":"https://browser.invalid/details"});
    windows.execute(&command("open", "open", args));
    for id in ["ok", "bad"] {
        let cmd = command(id, "download", Value::Null);
        let body = windows.execute(&cmd);
        assert_eq!(report(&hub, cmd, body).await, "sample");
        let (uri, headers, data) = rx.try_recv()?;
        let route = format!("/api/v2/runner-browser-commands/{id}");
        assert_eq!(
            uri.to_string(),
            format!("{route}/file?name=Sample+note.txt")
        );
        assert_eq!(headers["idempotency-key"], format!("browser-file-{id}"));
        assert_eq!(data.as_ref(), b"sample");
        let (uri, headers, data) = rx.try_recv()?;
        assert_eq!(uri.path(), format!("{route}/report"));
        assert_eq!(headers["idempotency-key"], format!("browser-report-{id}"));
        let body: Value = serde_json::from_slice(&data)?;
        assert!(body.get("file").is_none());
        assert_eq!(body["title"], "Details");
        if id == "ok" {
            assert_eq!(body["text"], "Sample note.txt");
            let (retry_uri, _, retry_data) = rx.try_recv()?;
            assert_eq!((retry_uri, retry_data), (uri, data));
        } else {
            assert_eq!(body["error"], "upload_failed");
        }
        assert!(rx.try_recv().is_err());
    }
    server.abort();
    Ok(())
}
