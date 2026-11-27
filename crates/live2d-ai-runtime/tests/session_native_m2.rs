//! 原生会话：一次真实回合、历史接回、口型与句子共用序号。
//! 不启用桌宠。模型是本测试自己拉起的 loopback，不是写死的回复字符串。

mod common;

use std::sync::{Arc, Mutex};

use live2d_ai_runtime::{ConversationConfig, EngineEvent, TurnStatus};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use common::{
    Handler, close_sock, engine, read_request, spawn_multi_server, spawn_tts_mock, sse_content,
    sse_done, write_head, write_pieces,
};

#[tokio::test]
async fn one_turn_resumes_and_shares_sentence_clock_without_pet() {
    let seen: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let record = Arc::clone(&seen);
    let llm_base = spawn_multi_server(Handler::new(move |mut sock| {
        let record = Arc::clone(&record);
        Box::pin(async move {
            let req = read_request(&mut sock).await;
            record
                .lock()
                .unwrap()
                .push(String::from_utf8_lossy(&req.body).into_owned());
            let pieces = vec![sse_content("今天天气不错。"), sse_done()];
            let total: usize = pieces.iter().map(Vec::len).sum();
            write_head(&mut sock, 200, "OK", "text/event-stream", total).await;
            write_pieces(&mut sock, &pieces, 0).await;
            close_sock(&mut sock).await;
        })
    }))
    .await;
    let (tts_base, _tts_inputs) = spawn_tts_mock().await;
    let mut config = ConversationConfig::default();
    config.max_history_pairs = 4;
    let mut eng = engine(&llm_base, &tts_base, config);
    let (event_tx, event_rx) = mpsc::channel(64);
    let report = eng
        .run_turn(7, "你好", event_tx, CancellationToken::new())
        .await;
    assert_eq!(report.status, TurnStatus::Completed);
    assert!(
        !report.assistant_text.is_empty(),
        "真实回合应有助手正文"
    );
    assert!(report.assistant_text.contains("今天天气不错"));

    let mut events = Vec::new();
    let mut event_rx = event_rx;
    while let Some(event) = event_rx.recv().await {
        events.push(event);
    }
    let ready_seq = events.iter().find_map(|event| match event {
        EngineEvent::SentenceReady { sentence_seq, .. } => Some(*sentence_seq),
        _ => None,
    });
    let audio_seq = events.iter().find_map(|event| match event {
        EngineEvent::AudioChunk { sentence_seq, .. } => Some(*sentence_seq),
        _ => None,
    });
    assert_eq!(
        ready_seq, audio_seq,
        "口型块和句子必须共用同一个序号：{events:?}"
    );
    assert!(ready_seq.is_some());

    eng.commit_completed_turn("你好", &report.assistant_text);
    assert_eq!(eng.history_len(), 1);
    let (event_tx, event_rx) = mpsc::channel(64);
    let again = eng
        .run_turn(8, "再说一句", event_tx, CancellationToken::new())
        .await;
    assert_eq!(again.status, TurnStatus::Completed);
    drop(event_rx);
    let bodies = seen.lock().unwrap();
    assert!(
        bodies.len() >= 2,
        "接回应再打一次模型，实际 {} 次",
        bodies.len()
    );
    assert!(
        bodies[1].contains("今天天气不错"),
        "第二轮请求应带上已提交的会话：{}",
        bodies[1]
    );
}
