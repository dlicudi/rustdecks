//! X-Plane 12 Web API client.
//!
//! Discovery via the UDP beacon, REST (port 8086) to resolve dataref/command
//! names to numeric ids, and a WebSocket for live value subscriptions and
//! command/dataref writes. One thread owns the socket; callers talk to it
//! through channels, so no async runtime is needed.

use std::collections::HashMap;
use std::io::ErrorKind;
use std::net::{Ipv4Addr, UdpSocket};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{json, Value as Json};
use tungstenite::stream::MaybeTlsStream;
use tungstenite::Message;

const BEACON_GROUP: Ipv4Addr = Ipv4Addr::new(239, 255, 1, 1);
const BEACON_PORT: u16 = 49707;
/// The WS thread only drains outgoing requests between reads, so this bounds
/// input-to-sim latency (and the tap-scheduler's timing granularity).
const WS_READ_TIMEOUT: Duration = Duration::from_millis(10);
/// REST lookups run on the app's main loop, so keep the worst case short:
/// while X-Plane is still loading, every unresolved name costs one timeout.
const REST_TIMEOUT: Duration = Duration::from_secs(1);
/// How long a momentary command is held active before release (see `run_command`).
const TAP_HOLD: Duration = Duration::from_millis(50);
/// How long a command stays released before the next queued tap of it begins:
/// at least one sim frame, or X-Plane never sees the gap and merges the taps.
const TAP_GAP: Duration = Duration::from_millis(40);
/// Taps of one command queued beyond this are dropped, so a fast spin can't
/// leave the knob "running on" for seconds after the hand stops.
const TAP_BACKLOG: u32 = 4;

/// Where X-Plane was found.
#[derive(Debug, Clone)]
pub struct SimAddr {
    pub host: String,
    pub xplane_version: i32,
}

/// A live value update for a subscribed dataref id.
#[derive(Debug, Clone)]
pub struct Update {
    pub id: i64,
    pub value: DataValue,
}

#[derive(Debug, Clone)]
pub enum DataValue {
    Num(f64),
    Array(Vec<f64>),
}

impl DataValue {
    /// Resolve to a scalar, indexing if this is an array reference.
    pub fn scalar(&self, index: Option<usize>) -> Option<f64> {
        match (self, index) {
            (DataValue::Num(n), _) => Some(*n),
            (DataValue::Array(a), Some(i)) => a.get(i).copied(),
            (DataValue::Array(a), None) => a.first().copied(),
        }
        .filter(|n| n.is_finite())
    }
}

/// Metadata for a resolved dataref.
#[derive(Debug, Clone)]
pub struct DatarefMeta {
    pub id: i64,
    pub writable: bool,
}

/// Listen for the X-Plane multicast beacon. `host` is taken from the packet
/// source; the REST/WS API is always on port 8086.
pub fn discover(timeout: Duration) -> Option<SimAddr> {
    let sock = UdpSocket::bind(("0.0.0.0", BEACON_PORT)).ok()?;
    sock.join_multicast_v4(&BEACON_GROUP, &Ipv4Addr::UNSPECIFIED).ok()?;
    sock.set_read_timeout(Some(timeout)).ok()?;
    let mut buf = [0u8; 1024];
    let (n, src) = sock.recv_from(&mut buf).ok()?;
    parse_beacon(&buf[..n]).map(|version| SimAddr {
        host: src.ip().to_string(),
        xplane_version: version,
    })
}

/// Parse a beacon packet, returning the X-Plane version number, or None if the
/// packet isn't a valid `BECN` master-X-Plane beacon.
fn parse_beacon(pkt: &[u8]) -> Option<i32> {
    if pkt.len() < 21 || &pkt[0..5] != b"BECN\x00" {
        return None;
    }
    // <BBiiIH : major, minor, host_id(i32), version(i32), role(u32), port(u16)
    let host_id = i32::from_le_bytes(pkt[7..11].try_into().ok()?);
    let version = i32::from_le_bytes(pkt[11..15].try_into().ok()?);
    if host_id != 1 {
        return None; // 1 = X-Plane (2 = PlaneMaker)
    }
    Some(version)
}

/// A request for the WS thread.
enum Out {
    /// A ready-to-send JSON message.
    Msg(String),
    /// A momentary command tap, timed by the WS thread's scheduler.
    Tap(i64),
}

/// A connected X-Plane session: REST resolution + a channel to the WS thread.
pub struct Sim {
    rest_base: String,
    agent: ureq::Agent,
    out: Sender<Out>,
    /// `req_id` counter, shared with the WS thread's taps. Keep ids small:
    /// taps numbered from 2^32 crashed X-Plane 12.4 on every press (a 32-bit
    /// parse, presumably), so one counter rather than disjoint high ranges.
    req: Arc<AtomicU64>,
}

impl Sim {
    /// Connect to the Web API at `host`, pick the API version, and spawn the
    /// WebSocket thread. Returns the handle and the stream of value updates.
    pub fn connect(host: &str, port: u16) -> Result<(Sim, Receiver<Update>), String> {
        let agent = ureq::builder().timeout(REST_TIMEOUT).build();
        let version = detect_version(&agent, host, port);
        let rest_base = format!("http://{host}:{port}/api/{version}");
        let ws_url = format!("ws://{host}:{port}/api/{version}");

        let (mut socket, _) =
            tungstenite::connect(&ws_url).map_err(|e| format!("ws connect {ws_url}: {e}"))?;
        if let MaybeTlsStream::Plain(s) = socket.get_mut() {
            s.set_read_timeout(Some(WS_READ_TIMEOUT))
                .map_err(|e| e.to_string())?;
        }

        let (out_tx, out_rx) = mpsc::channel::<Out>();
        let (up_tx, up_rx) = mpsc::channel::<Update>();
        let req = Arc::new(AtomicU64::new(1));
        let ws_req = req.clone();
        std::thread::spawn(move || ws_loop(socket, out_rx, up_tx, ws_req));

        Ok((
            Sim {
                rest_base,
                agent,
                out: out_tx,
                req,
            },
            up_rx,
        ))
    }

    fn next_req(&self) -> u64 {
        self.req.fetch_add(1, Ordering::Relaxed)
    }

    /// Resolve a dataref name (without any `[index]` suffix) to its id.
    pub fn dataref(&self, name: &str) -> Option<DatarefMeta> {
        let url = format!("{}/datarefs?filter[name]={}", self.rest_base, name);
        let body: Json = self.agent.get(&url).call().ok()?.into_json().ok()?;
        let item = body.get("data")?.as_array()?.first()?;
        Some(DatarefMeta {
            id: item.get("id")?.as_i64()?,
            writable: item.get("is_writable").and_then(Json::as_bool).unwrap_or(false),
        })
    }

    /// Read a string (`data`-type) dataref once over REST. One-shot only —
    /// string datarefs stay outside the live subscription path.
    pub fn string_value(&self, name: &str) -> Option<String> {
        fetch_string(&self.agent, &self.rest_base, name)
    }

    /// Resolve a command name to its id.
    pub fn command(&self, name: &str) -> Option<i64> {
        let url = format!("{}/commands?filter[name]={}", self.rest_base, name);
        let body: Json = self.agent.get(&url).call().ok()?.into_json().ok()?;
        body.get("data")?.as_array()?.first()?.get("id")?.as_i64()
    }

    /// Subscribe to live values for the given dataref ids (whole datarefs).
    pub fn subscribe(&self, ids: &[i64]) {
        if ids.is_empty() {
            return;
        }
        let datarefs: Vec<Json> = ids.iter().map(|id| json!({ "id": id })).collect();
        self.send(json!({
            "type": "dataref_subscribe_values",
            "req_id": self.next_req(),
            "params": { "datarefs": datarefs },
        }));
    }

    /// Stop live values for the given dataref ids (a page no longer shown).
    pub fn unsubscribe(&self, ids: &[i64]) {
        if ids.is_empty() {
            return;
        }
        let datarefs: Vec<Json> = ids.iter().map(|id| json!({ "id": id })).collect();
        self.send(json!({
            "type": "dataref_unsubscribe_values",
            "req_id": self.next_req(),
            "params": { "datarefs": datarefs },
        }));
    }

    /// Write a value to a dataref id — to one element when `index` is given
    /// (an array dataref like `ignition_key[1]`).
    pub fn set_dataref(&self, id: i64, index: Option<usize>, value: f64) {
        let mut entry = json!({ "id": id, "value": value });
        if let Some(i) = index {
            entry["index"] = json!(i);
        }
        self.send(json!({
            "type": "dataref_set_values",
            "req_id": self.next_req(),
            "params": { "datarefs": [entry] },
        }));
    }

    /// Begin a command and hold it active (e.g. a starter cranking while the
    /// key is held). Pair with `end_command`; X-Plane also auto-releases every
    /// held command if the WebSocket session drops.
    pub fn begin_command(&self, id: i64) {
        self.send(json!({
            "type": "command_set_is_active",
            "req_id": self.next_req(),
            "params": { "commands": [ { "id": id, "is_active": true } ] },
        }));
    }

    /// End a command previously begun with `begin_command`.
    pub fn end_command(&self, id: i64) {
        self.send(json!({
            "type": "command_set_is_active",
            "req_id": self.next_req(),
            "params": { "commands": [ { "id": id, "is_active": false } ] },
        }));
    }

    /// Fire a command as a momentary tap. X-Plane samples command state once per
    /// frame, so a press that goes active and inactive within a single frame is
    /// missed about half the time (measured against the live sim). The WS
    /// thread holds it active for `TAP_HOLD` — several frames — then releases
    /// it explicitly (not via X-Plane's `duration`, so a dropped field can't
    /// leave it stuck). Repeat taps of one command queue behind a `TAP_GAP`
    /// release, so each encoder detent registers instead of merging into one
    /// long hold.
    pub fn run_command(&self, id: i64) {
        let _ = self.out.send(Out::Tap(id));
    }

    fn send(&self, msg: Json) {
        let _ = self.out.send(Out::Msg(msg.to_string()));
    }
}

/// Where one command is in its tap cycle.
#[derive(Debug, Clone, Copy, PartialEq)]
enum TapPhase {
    Idle,
    /// Active; release at this instant.
    Held(Instant),
    /// Released; the next queued tap may begin at this instant.
    Gap(Instant),
}

/// Per-command tap scheduler, driven by the WS thread: serializes taps of
/// the same command into distinct active/inactive cycles.
#[derive(Default)]
struct Taps {
    cmds: HashMap<i64, (TapPhase, u32)>,
}

impl Taps {
    fn tap(&mut self, id: i64) {
        let (_, queued) = self.cmds.entry(id).or_insert((TapPhase::Idle, 0));
        *queued = (*queued + 1).min(TAP_BACKLOG);
    }

    /// Advance every command to `now`; returns the `(id, is_active)` edges to send.
    fn due(&mut self, now: Instant) -> Vec<(i64, bool)> {
        let mut edges = Vec::new();
        for (&id, (phase, queued)) in self.cmds.iter_mut() {
            if matches!(*phase, TapPhase::Held(t) if now >= t) {
                edges.push((id, false));
                *phase = TapPhase::Gap(now + TAP_GAP);
            }
            if matches!(*phase, TapPhase::Gap(t) if now >= t) {
                *phase = TapPhase::Idle;
            }
            if *phase == TapPhase::Idle && *queued > 0 {
                *queued -= 1;
                edges.push((id, true));
                *phase = TapPhase::Held(now + TAP_HOLD);
            }
        }
        self.cmds.retain(|_, (phase, queued)| *phase != TapPhase::Idle || *queued > 0);
        edges
    }
}

/// Ask `/api/capabilities` for the newest supported API version (falls back to v2).
fn detect_version(agent: &ureq::Agent, host: &str, port: u16) -> String {
    let url = format!("http://{host}:{port}/api/capabilities");
    let fallback = "v2".to_string();
    let Ok(resp) = agent.get(&url).call() else {
        return fallback;
    };
    let Ok(body): Result<Json, _> = resp.into_json() else {
        return fallback;
    };
    body.get("api")
        .and_then(|a| a.get("versions"))
        .and_then(Json::as_array)
        .and_then(|v| v.last())
        .and_then(Json::as_str)
        .map(String::from)
        .unwrap_or(fallback)
}

/// The WebSocket thread: drain outgoing requests, then read inbound updates.
fn ws_loop(
    mut socket: tungstenite::WebSocket<MaybeTlsStream<std::net::TcpStream>>,
    out_rx: Receiver<Out>,
    up_tx: Sender<Update>,
    req: Arc<AtomicU64>,
) {
    let mut taps = Taps::default();
    loop {
        // Flush any pending outgoing requests first (bounded latency = read timeout).
        loop {
            match out_rx.try_recv() {
                Ok(Out::Msg(text)) => {
                    if socket.send(Message::Text(text)).is_err() {
                        return;
                    }
                }
                Ok(Out::Tap(id)) => taps.tap(id),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return,
            }
        }
        for (id, active) in taps.due(Instant::now()) {
            let msg = json!({
                "type": "command_set_is_active",
                "req_id": req.fetch_add(1, Ordering::Relaxed),
                "params": { "commands": [ { "id": id, "is_active": active } ] },
            });
            if socket.send(Message::Text(msg.to_string())).is_err() {
                return;
            }
        }

        match socket.read() {
            Ok(Message::Text(text)) => {
                for up in parse_updates(&text) {
                    if up_tx.send(up).is_err() {
                        return;
                    }
                }
            }
            Ok(Message::Ping(p)) => {
                let _ = socket.send(Message::Pong(p));
            }
            Ok(Message::Close(_)) => return,
            Ok(_) => {}
            Err(tungstenite::Error::Io(e))
                if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(_) => return,
        }
    }
}

/// Parse a `dataref_update_values` message into per-id updates. Other message
/// types (result, command updates) are ignored.
fn parse_updates(text: &str) -> Vec<Update> {
    let Ok(msg): Result<Json, _> = serde_json::from_str(text) else {
        return Vec::new();
    };
    if msg.get("type").and_then(Json::as_str) != Some("dataref_update_values") {
        return Vec::new();
    }
    let Some(data) = msg.get("data").and_then(Json::as_object) else {
        return Vec::new();
    };
    data.iter()
        .filter_map(|(k, v)| {
            let id = k.parse::<i64>().ok()?;
            let value = json_to_value(v)?;
            Some(Update { id, value })
        })
        .collect()
}

fn json_to_value(v: &Json) -> Option<DataValue> {
    if let Some(n) = v.as_f64() {
        return Some(DataValue::Num(n));
    }
    if let Some(b) = v.as_bool() {
        return Some(DataValue::Num(if b { 1.0 } else { 0.0 }));
    }
    if let Some(arr) = v.as_array() {
        // Keep the original indices even if a channel is unavailable.
        // Dropping a null lever could shift a spare zero into engine 2.
        let nums = arr.iter().map(|v| v.as_f64().unwrap_or(f64::NAN)).collect();
        return Some(DataValue::Array(nums));
    }
    None // string/data-type datarefs not handled yet
}

/// Ask a running sim which aircraft is loaded (ICAO type). REST-only — no
/// WebSocket session — so startup profile autodetect can sniff and move on.
pub fn loaded_aircraft(host: &str, port: u16) -> Option<String> {
    let agent = ureq::builder().timeout(REST_TIMEOUT).build();
    let base = format!("http://{host}:{port}/api/{}", detect_version(&agent, host, port));
    fetch_string(&agent, &base, "sim/aircraft/view/acf_ICAO")
}

/// Resolve and fetch a string dataref over REST. The Web API returns byte
/// arrays base64-encoded; decode and trim at the first NUL.
fn fetch_string(agent: &ureq::Agent, rest_base: &str, name: &str) -> Option<String> {
    let url = format!("{rest_base}/datarefs?filter[name]={name}");
    let body: Json = agent.get(&url).call().ok()?.into_json().ok()?;
    let id = body.get("data")?.as_array()?.first()?.get("id")?.as_i64()?;
    let url = format!("{rest_base}/datarefs/{id}/value");
    let body: Json = agent.get(&url).call().ok()?.into_json().ok()?;
    let bytes = base64_decode(body.get("data")?.as_str()?)?;
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    Some(String::from_utf8_lossy(&bytes[..end]).trim().to_string())
}

/// Decode standard base64 (the Web API's encoding for `data` datarefs).
/// Hand-rolled to keep the dependency list flat; rejects malformed input.
fn base64_decode(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() / 4 * 3);
    let mut acc: u32 = 0;
    let mut bits = 0;
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => break,
            _ => return None,
        };
        acc = (acc << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Some(out)
}

/// Split a dataref reference into its name and optional `[index]`.
pub fn split_ref(s: &str) -> (&str, Option<usize>) {
    if let Some(open) = s.rfind('[') {
        if s.ends_with(']') {
            if let Ok(i) = s[open + 1..s.len() - 1].parse::<usize>() {
                return (&s[..open], Some(i));
            }
        }
    }
    (s, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn beacon_parsing() {
        let mut pkt = Vec::new();
        pkt.extend_from_slice(b"BECN\x00");
        pkt.push(1); // major
        pkt.push(1); // minor
        pkt.extend_from_slice(&1i32.to_le_bytes()); // host_id = X-Plane
        pkt.extend_from_slice(&121400i32.to_le_bytes()); // version
        pkt.extend_from_slice(&1u32.to_le_bytes()); // role
        pkt.extend_from_slice(&49000u16.to_le_bytes()); // udp port
        assert_eq!(parse_beacon(&pkt), Some(121400));

        // PlaneMaker (host_id 2) is rejected
        pkt[7] = 2;
        assert_eq!(parse_beacon(&pkt), None);

        assert_eq!(parse_beacon(b"junk"), None);
    }

    #[test]
    fn parse_update_message() {
        let text = r#"{"type":"dataref_update_values","data":{"42":3.5,"7":[1.0,0.0,2.0],"9":true}}"#;
        let mut ups = parse_updates(text);
        ups.sort_by_key(|u| u.id);
        assert_eq!(ups.len(), 3);
        assert!(matches!(ups[0], Update { id: 7, value: DataValue::Array(_) }));
        assert_eq!(ups[1].value.scalar(None), Some(1.0)); // id 9 = true
        assert_eq!(ups[2].value.scalar(None), Some(3.5)); // id 42
    }

    #[test]
    fn missing_array_reading_does_not_shift_later_channels() {
        let updates = parse_updates(r#"{"type":"dataref_update_values","data":{"7":[0,null,0,0,1]}}"#);
        let value = &updates[0].value;
        assert_eq!(value.scalar(Some(0)), Some(0.0));
        assert_eq!(value.scalar(Some(1)), None);
        assert_eq!(value.scalar(Some(4)), Some(1.0));
    }

    #[test]
    fn ignores_non_updates() {
        assert!(parse_updates(r#"{"type":"result","req_id":1,"success":true}"#).is_empty());
    }

    #[test]
    fn array_indexing() {
        let v = DataValue::Array(vec![10.0, 20.0, 30.0]);
        assert_eq!(v.scalar(Some(1)), Some(20.0));
        assert_eq!(v.scalar(Some(9)), None);
        assert_eq!(DataValue::Num(5.0).scalar(Some(2)), Some(5.0));
    }

    #[test]
    fn base64_decoding() {
        // A real acf_ICAO payload from the Web API: "C172" + NUL padding.
        let bytes = base64_decode("QzE3MgAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA==").unwrap();
        let end = bytes.iter().position(|&b| b == 0).unwrap();
        assert_eq!(&bytes[..end], b"C172");
        assert_eq!(base64_decode("aGk="), Some(b"hi".to_vec()));
        assert_eq!(base64_decode("not base64!"), None);
    }

    /// Repeat taps of one command become distinct active/inactive cycles (a
    /// fast knob spin must not merge into one long hold); the backlog is capped.
    #[test]
    fn taps_serialize_per_command() {
        let mut taps = Taps::default();
        let t0 = Instant::now();
        taps.tap(1);
        taps.tap(1);
        taps.tap(2);
        let mut edges = taps.due(t0);
        edges.sort();
        assert_eq!(edges, vec![(1, true), (2, true)]); // one each; 1's second waits
        assert!(taps.due(t0 + TAP_HOLD / 2).is_empty());
        let mut edges = taps.due(t0 + TAP_HOLD);
        edges.sort();
        assert_eq!(edges, vec![(1, false), (2, false)]);
        let t1 = t0 + TAP_HOLD + TAP_GAP;
        assert_eq!(taps.due(t1), vec![(1, true)]); // second tap after the gap
        assert_eq!(taps.due(t1 + TAP_HOLD), vec![(1, false)]);
        assert!(taps.due(t1 + TAP_HOLD + TAP_GAP).is_empty());
        assert!(taps.cmds.is_empty());

        for _ in 0..10 {
            taps.tap(3);
        }
        assert_eq!(taps.cmds[&3].1, TAP_BACKLOG);
    }

    #[test]
    fn ref_splitting() {
        assert_eq!(split_ref("sim/foo/bar"), ("sim/foo/bar", None));
        assert_eq!(split_ref("sim/foo/bar[3]"), ("sim/foo/bar", Some(3)));
        assert_eq!(split_ref("sim/foo[x]"), ("sim/foo[x]", None));
    }
}
