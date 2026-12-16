use std::io::BufReader;
use std::thread;

use csvx_ipc::transport::Listener;
use csvx_ipc::{HelloResult, Limits, PROTOCOL_VERSION, Request, Response, methods};
use csvx_mcp::IpcClient;
use serde_json::json;

#[test]
fn ipc_client_handshakes_and_calls() {
    let dir = tempfile::tempdir().expect("tempdir");
    let endpoint = dir.path().join("mcp.sock");
    let mut listener = Listener::bind(&endpoint).expect("bind");
    let server = thread::spawn(move || {
        let stream = listener.accept().expect("accept");
        let mut reader = BufReader::new(&stream);
        let hello: Request = serde_json::from_value(
            csvx_ipc::read_frame(&mut reader)
                .expect("read")
                .expect("frame"),
        )
        .expect("hello");
        assert_eq!(hello.method, methods::HELLO);
        let mut writer = &stream;
        csvx_ipc::write_frame(
            &mut writer,
            &Response::ok(
                hello.id,
                serde_json::to_value(HelloResult {
                    protocol: PROTOCOL_VERSION,
                    app_version: "test".into(),
                    capabilities: vec!["datasets".into()],
                    limits: Limits::default(),
                })
                .expect("hello"),
            ),
        )
        .expect("write hello");

        let list: Request = serde_json::from_value(
            csvx_ipc::read_frame(&mut reader)
                .expect("read")
                .expect("frame"),
        )
        .expect("list");
        assert_eq!(list.method, methods::DATASETS_LIST);
        let mut writer = &stream;
        csvx_ipc::write_frame(
            &mut writer,
            &Response::ok(
                list.id,
                json!({"datasets": [], "total": 0, "next_cursor": null}),
            ),
        )
        .expect("write list");
    });

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let client = IpcClient::with_endpoint(endpoint);
    let value = runtime
        .block_on(client.call(methods::DATASETS_LIST, json!({})))
        .expect("list");
    assert_eq!(value["total"], 0);
    server.join().expect("server");
}
