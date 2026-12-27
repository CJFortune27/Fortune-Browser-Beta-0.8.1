//! Relé: el navegador no puede fijar Origin; Rust mueve los bytes (ya cifrados).
use std::{cell::RefCell, io::ErrorKind, sync::mpsc::{channel, Receiver, Sender, TryRecvError}, time::Duration};
use tungstenite::{client::IntoClientRequest, stream::MaybeTlsStream, Error, Message};

pub fn relay(out: impl Fn(String) + Clone + Send + 'static) -> impl Fn(&str) {
    let tx: RefCell<Option<Sender<Vec<u8>>>> = RefCell::new(None);
    move |m: &str| {
        let (cmd, arg) = m.split_once(' ').unwrap_or((m, ""));
        match cmd {
            "open" => { let (s, r) = channel(); *tx.borrow_mut() = Some(s); let (o, g) = (out.clone(), arg.to_string());
                std::thread::spawn(move || { let _ = run(&g, r, &o); o(format!("waNet.closed({})", g.parse::<u32>().unwrap_or(0))) }); }
            "send" => if let Some(s) = tx.borrow().as_ref() { let _ = s.send(arg.split(',').filter_map(|n| n.parse().ok()).collect()); },
            "close" => { tx.borrow_mut().take(); }
            "http" => { let Some((id, json)) = arg.split_once(' ') else { return };
                let Ok(id) = id.parse::<u32>() else { return };
                let (json, o) = (json.to_string(), out.clone());
                std::thread::spawn(move || {
                    let (st, body) = http(&json).unwrap_or((599, Vec::new()));
                    o(format!("waHttp({id},{st},{body:?})"));
                }); }
            _ => {}
        }
    }
}

fn run(g: &str, rx: Receiver<Vec<u8>>, out: &impl Fn(String)) -> Result<(), Box<dyn std::error::Error>> {
    let g: u32 = g.parse()?;
    let mut req = "wss://web.whatsapp.com/ws/chat".into_client_request()?;
    req.headers_mut().insert("Origin", "https://web.whatsapp.com".parse()?);
    let (mut ws, _) = tungstenite::connect(req)?;
    if let MaybeTlsStream::Rustls(s) = ws.get_ref() { s.get_ref().set_read_timeout(Some(Duration::from_millis(100)))?; }
    out(format!("waNet.open({g})"));
    loop {
        loop { match rx.try_recv() { Ok(d) => ws.send(Message::binary(d))?, Err(TryRecvError::Empty) => break, Err(_) => return Ok(()) } }
        match ws.read() {
            Ok(Message::Binary(b)) => out(format!("waNet.data({g},{:?})", &b[..])),
            Ok(Message::Close(_)) => return Ok(()),
            Ok(_) => {}
            Err(Error::Io(e)) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(e) => return Err(e.into()),
        }
    }
}

/// Solo HTTPS hacia WhatsApp (y el archivo de versión).
fn http(json: &str) -> Result<(u16, Vec<u8>), Box<dyn std::error::Error>> {
    let v: serde_json::Value = serde_json::from_str(json)?;
    let url = url::Url::parse(v["u"].as_str().ok_or("url")?)?;
    let host = url.host_str().unwrap_or("");
    let allowed = host.ends_with(".whatsapp.net") || host.ends_with(".whatsapp.com")
        || url.as_str() == "https://connect.facebook.net/en_US/sdk.js";
    if url.scheme() != "https" || !allowed { return Err("host".into()); }
    let mut req = ureq::http::Request::builder().method(v["m"].as_str().unwrap_or("GET")).uri(url.as_str()).header("Origin", "https://web.whatsapp.com");
    for (k, val) in v["h"].as_object().into_iter().flatten() {
        if !k.eq_ignore_ascii_case("origin") { req = req.header(k.as_str(), val.as_str().unwrap_or("")); }
    }
    let body: Vec<u8> = v["b"].as_array().into_iter().flatten().filter_map(|n| n.as_u64().map(|n| n as u8)).collect();
    let agent: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).max_redirects(0).build().into();
    let mut res = if body.is_empty() && req.method_ref().is_some_and(|m| m == "GET") { agent.run(req.body(())?)? } else { agent.run(req.body(body)?)? };
    Ok((res.status().as_u16(), res.body_mut().with_config().limit(32 << 20).read_to_vec()?))
}
