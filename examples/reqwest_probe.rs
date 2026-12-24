use futures::StreamExt;

#[tokio::main]
async fn main() {
    let url = std::env::args().nth(1).unwrap_or_else(|| "http://127.0.0.1:19998/v1/chat/completions".into());
    let client = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(10))
        .read_timeout(std::time::Duration::from_secs(20))
        .build()
        .unwrap();
    let body = serde_json::json!({
        "model": "qwen4-35b-a3b-ud-iq4_xs",
        "messages": [{"role":"user","content":"Reply with exactly one word: ok."}],
        "max_tokens": 32, "stream": true, "temperature": 0
    });
    let t0 = std::time::Instant::now();
    let resp = match client.post(&url).json(&body).send().await {
        Ok(r) => r,
        Err(e) => {
            let mut src: Option<&dyn std::error::Error> = std::error::Error::source(&e);
            println!("SEND ERR after {:?}: {e:?}", t0.elapsed());
            while let Some(s) = src { println!("  cause: {s:?}"); src = std::error::Error::source(s); }
            return;
        }
    };
    println!("status={} ct={:?} after {:?}", resp.status().as_u16(), resp.headers().get("content-type"), t0.elapsed());
    let mut st = resp.bytes_stream();
    let mut n = 0usize;
    let mut first = true;
    while let Some(c) = st.next().await {
        match c {
            Ok(b) => { if first { println!("first chunk after {:?} ({} bytes)", t0.elapsed(), b.len()); first = false; } n += b.len(); }
            Err(e) => { println!("CHUNK ERR after {:?}: {e}", t0.elapsed()); return; }
        }
    }
    println!("done: {} bytes in {:?}", n, t0.elapsed());
}
