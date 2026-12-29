//! ChatGPT 연결 — 'ChatGPT로 계속하기'(Sign in with ChatGPT)로 사용자의 ChatGPT 플랜 사용량을 씀
//!
//! - API 키 없음. 사용량은 ChatGPT 플랜(Work·Codex 몫)에서 빠지고, 사용자가 ChatGPT 설정에서 앱별 주간 한도를 정함
//! - 로그인: 시스템 브라우저 + PKCE + PC 안 수신 주소(`http://127.0.0.1:<port>/auth/callback`)
//! - 처음 로그인하면 이 PC용 앱 번호(client_id)를 받아 두고 다음 로그인에 다시 씀
//! - 토큰은 PC 안에만 — 윈도는 사용자 계정 암호화(DPAPI)로 보관, 로그·주소에 절대 넣지 않음
//! - 질문 글만 보냄 (문서 내용은 보내지 않음)
//!
//! 규격: developers.openai.com/siwc (오픈소스·PC 앱용 ChatGPT 플랜 사용)

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const AUTH_BASE: &str = "https://auth.openai.com";
const API_BASE: &str = "https://api.openai.com/v1";
/// 토큰을 쓸 곳 (모의 서버 시험에서도 이 값 그대로)
const RESOURCE: &str = "https://api.openai.com/v1";
const SCOPES: &str = "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";
/// 플랜 사용량을 쓸 수 있게 허락받았는지 보는 권한
const PLAN_SCOPE: &str = "chatgpt.tokens.use.direct";
/// 처음 등록할 때 쓰는 이름 (ChatGPT 설정의 앱 목록에 보임)
const APP_NAME: &str = "FeatherFind";
/// 사용량 관리 (ChatGPT 설정)
pub const USAGE_URL: &str = "https://chatgpt.com/settings/usage";
/// 로그인을 기다리는 최대 시간
const SIGN_IN_WAIT: Duration = Duration::from_secs(600);

/// 시험용 주소 바꾸기 — PC 안(모의 서버) 주소만 받음 (토큰이 다른 곳으로 새지 않게)
fn test_override(var: &str) -> Option<String> {
    std::env::var(var).ok().filter(|v| is_test_server(v))
}

fn auth_base() -> String {
    test_override("FF_OPENAI_AUTH").unwrap_or_else(|| AUTH_BASE.to_string())
}

fn api_base() -> String {
    test_override("FF_OPENAI_API").unwrap_or_else(|| API_BASE.to_string())
}

/// 모의 서버 시험 중 (PC 안 주소) — 서명 확인을 건너뛰고 프록시를 쓰지 않음
fn is_test_server(base: &str) -> bool {
    let rest = base.strip_prefix("http://127.0.0.1").or_else(|| base.strip_prefix("http://localhost"));
    // 127.0.0.1.example.com 같은 주소는 아님
    matches!(rest, Some(r) if r.is_empty() || r.starts_with(':') || r.starts_with('/'))
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

// ───────────── 오류 ─────────────

#[derive(Debug, Clone, PartialEq)]
pub enum AiError {
    /// 로그인 안 됨
    NotSignedIn,
    /// 다시 로그인해야 함 (연결이 끊김·토큰 만료)
    NeedsReauth,
    /// 로그인은 됐지만 ChatGPT 플랜 사용을 허락하지 않음
    PlanNotGranted,
    /// 이 계정·작업 공간은 플랜 사용 불가
    NotEligible,
    /// 사용량 한도 (플랜 또는 이 앱 한도)
    UsageLimit,
    /// 잠시 쓸 수 없음 (다시 해 보면 됨)
    Unavailable,
    /// 로그인 취소
    Cancelled,
    /// 사용자가 검색을 멈춤
    Stopped,
    /// 네트워크
    Network(String),
    /// 그 밖 (코드, 설명)
    Other(String, String),
}

impl AiError {
    /// 화면에 보일 말
    pub fn message(&self) -> String {
        match self {
            AiError::NotSignedIn => "ChatGPT로 로그인하면 질문으로 찾을 수 있어요".into(),
            AiError::NeedsReauth => "ChatGPT 연결이 끊겼어요 — 다시 로그인해 주세요".into(),
            AiError::PlanNotGranted => "로그인할 때 'ChatGPT 플랜 사용'을 허용하지 않았어요 — 다시 로그인해 허용해 주세요".into(),
            AiError::NotEligible => "이 ChatGPT 계정(또는 회사 작업 공간)은 다른 앱에서 플랜을 쓸 수 없어요".into(),
            AiError::UsageLimit => "사용량 한도에 닿았어요 — ChatGPT 플랜이나 이 앱에 정한 한도일 수 있어요".into(),
            AiError::Unavailable => "ChatGPT를 잠시 쓸 수 없어요 — 조금 뒤 다시 해 보세요".into(),
            AiError::Cancelled => "로그인을 취소했어요".into(),
            AiError::Stopped => "멈췄어요".into(),
            AiError::Network(m) => format!("인터넷 연결을 확인해 주세요 ({m})"),
            AiError::Other(c, m) if m.is_empty() => format!("ChatGPT 오류: {c}"),
            AiError::Other(c, m) => format!("ChatGPT 오류: {c} — {m}"),
        }
    }
}

// ───────────── 보관 ─────────────

/// 로그인 정보 (토큰 포함 — 암호화해 보관)
#[derive(Serialize, Deserialize, Clone, Default)]
struct Creds {
    email: String,
    issuer: String,
    subject: String,
    client_id: String,
    ext_agent_host_id: String,
    id_token: String,
    access_token: String,
    refresh_token: String,
    token_type: String,
    /// 이 시각(유닉스 초)에 만료
    expires_at: u64,
    /// 이 시각 전에는 갱신하지 않음 (0이면 제한 없음)
    earliest_refresh_at: u64,
    scopes: String,
    saved_at: u64,
}

/// 숨길 필요 없는 정보 (이 PC 번호·앱 번호·고른 모델)
#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(default)]
struct Meta {
    /// 이 PC 설치마다 한 번 만드는 번호 (urn:uuid:…) — 사람을 알아볼 수 없는 값
    host_id: String,
    /// 마지막으로 받은 앱 번호 (같은 계정 다시 로그인할 때 씀)
    client_id: String,
    email: String,
    model: String,
    /// 받아 둔 모델 목록 (번호, 이름)
    models: Vec<(String, String)>,
    /// 다시 로그인해야 함
    needs_reauth: bool,
}

#[cfg(windows)]
fn protect(data: &[u8]) -> Option<Vec<u8>> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{CryptProtectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB};
    let input = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 };
    let mut out = CRYPT_INTEGER_BLOB::default();
    // SAFETY: 입력 버퍼는 이 함수 동안 살아 있고, 출력은 LocalFree 로 돌려줌
    unsafe {
        if CryptProtectData(&input, std::ptr::null(), std::ptr::null(), std::ptr::null(), std::ptr::null(), CRYPTPROTECT_UI_FORBIDDEN, &mut out) == 0 {
            return None;
        }
        let v = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        LocalFree(out.pbData as _);
        Some(v)
    }
}

#[cfg(windows)]
fn unprotect(data: &[u8]) -> Option<Vec<u8>> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB};
    let input = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 };
    let mut out = CRYPT_INTEGER_BLOB::default();
    // SAFETY: 위와 같음
    unsafe {
        if CryptUnprotectData(&input, std::ptr::null_mut(), std::ptr::null(), std::ptr::null(), std::ptr::null(), CRYPTPROTECT_UI_FORBIDDEN, &mut out) == 0 {
            return None;
        }
        let v = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        LocalFree(out.pbData as _);
        Some(v)
    }
}

#[cfg(not(windows))]
fn protect(data: &[u8]) -> Option<Vec<u8>> {
    Some(data.to_vec())
}

#[cfg(not(windows))]
fn unprotect(data: &[u8]) -> Option<Vec<u8>> {
    Some(data.to_vec())
}

/// 통째로 바꿔 쓰기 (반쯤 쓴 파일이 남지 않게)
fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp");
    {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
    }
    std::fs::rename(&tmp, path)
}

// ───────────── 작은 도구 ─────────────

const B64URL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

pub fn b64url(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        out.push(B64URL[(n >> 18) as usize & 63] as char);
        out.push(B64URL[(n >> 12) as usize & 63] as char);
        if c.len() > 1 {
            out.push(B64URL[(n >> 6) as usize & 63] as char);
        }
        if c.len() > 2 {
            out.push(B64URL[n as usize & 63] as char);
        }
    }
    out
}

/// base64url(채움 있든 없든)·base64 둘 다 읽음
pub fn b64url_decode(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0u32);
    for ch in s.bytes() {
        let v = match ch {
            b'A'..=b'Z' => ch - b'A',
            b'a'..=b'z' => ch - b'a' + 26,
            b'0'..=b'9' => ch - b'0' + 52,
            b'-' | b'+' => 62,
            b'_' | b'/' => 63,
            b'=' => break,
            _ => return None,
        } as u32;
        acc = acc << 6 | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

fn random_bytes(n: usize) -> Vec<u8> {
    use ring::rand::SecureRandom;
    let mut v = vec![0u8; n];
    ring::rand::SystemRandom::new().fill(&mut v).expect("운영체제 난수");
    v
}

fn sha256(data: &[u8]) -> Vec<u8> {
    ring::digest::digest(&ring::digest::SHA256, data).as_ref().to_vec()
}

/// 주소 글자 안전하게 (RFC 3986 예약 안 된 글자만 그대로)
pub fn pct(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub fn pct_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < b.len() => {
                let h = std::str::from_utf8(&b[i + 1..i + 3]).ok().and_then(|x| u8::from_str_radix(x, 16).ok());
                match h {
                    Some(v) => {
                        out.push(v);
                        i += 2;
                    }
                    None => out.push(b'%'),
                }
            }
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn parse_query(q: &str) -> Vec<(String, String)> {
    q.split('&').filter(|p| !p.is_empty()).map(|p| match p.split_once('=') {
        Some((k, v)) => (pct_decode(k), pct_decode(v)),
        None => (pct_decode(p), String::new()),
    }).collect()
}

fn get<'a>(kv: &'a [(String, String)], k: &str) -> Option<&'a str> {
    kv.iter().find(|(a, _)| a == k).map(|(_, b)| b.as_str())
}

// ring 암호 처리 — 작은 실행 파일·교차 빌드를 위해 고름 (양자 내성 키 교환만 빠짐)
#[allow(deprecated)]
fn agent(base: &str) -> ureq::Agent {
    let tls = ureq::tls::TlsConfig::builder()
        .provider(ureq::tls::TlsProvider::Rustls)
        .root_certs(ureq::tls::RootCerts::PlatformVerifier)
        .unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .build();
    let mut b = ureq::Agent::config_builder()
        .tls_config(tls)
        .http_status_as_error(false)
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_global(Some(Duration::from_secs(90)))
        .user_agent(concat!("FeatherFind/", env!("CARGO_PKG_VERSION")));
    if is_test_server(base) {
        b = b.proxy(None);
    }
    b.build().new_agent()
}

fn net_err(e: ureq::Error) -> AiError {
    AiError::Network(e.to_string())
}

/// 오류 본문에서 (코드, 설명)
fn error_of(body: &str) -> (String, String) {
    let v: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    let e = if v.get("error").map(|e| e.is_object()).unwrap_or(false) { &v["error"] } else { &v };
    let code = e.get("code").and_then(|c| c.as_str()).or_else(|| v.get("error").and_then(|c| c.as_str())).unwrap_or("").to_string();
    let msg = e
        .get("message")
        .or_else(|| v.get("error_description"))
        .or_else(|| v.get("detail"))
        .and_then(|m| m.as_str())
        .unwrap_or("")
        .chars()
        .take(200)
        .collect();
    (code, msg)
}

/// 응답 오류 코드 → 화면 오류
fn map_error(status: u16, code: &str, msg: &str) -> AiError {
    match code {
        "subscription_sharing_user_not_eligible" => AiError::NotEligible,
        "subscription_sharing_usage_limit_exceeded" => AiError::UsageLimit,
        "subscription_sharing_usage_unavailable" | "subscription_sharing_user_unavailable" => AiError::Unavailable,
        "chatpass_v2_scope_not_authorized" => AiError::PlanNotGranted,
        _ => match status {
            429 => AiError::UsageLimit,
            502..=504 => AiError::Unavailable,
            _ => AiError::Other(if code.is_empty() { format!("HTTP {status}") } else { code.to_string() }, msg.to_string()),
        },
    }
}

const TERMINAL_REFRESH: [&str; 6] =
    ["invalid_grant", "invalid_refresh_token", "token_expired", "refresh_token_expired", "refresh_token_invalidated", "refresh_token_reused"];

// ───────────── 로그인 상태 ─────────────

#[derive(Clone, Debug, PartialEq)]
pub enum View {
    SignedOut,
    /// 브라우저 로그인을 기다리는 중
    Waiting,
    SignedIn { email: String },
    /// 다시 로그인해야 함
    NeedsReauth { email: String },
}

struct State {
    meta: Meta,
    creds: Option<Creds>,
    waiting: bool,
    /// 마지막 로그인 실패 (화면에 한 번 보임)
    last_error: Option<AiError>,
    /// 막 로그인 성공 (첫 안내 창을 띄울지 화면이 가져감)
    just_signed_in: bool,
}

pub struct ChatGpt {
    dir: PathBuf,
    st: Mutex<State>,
    /// 토큰 갱신은 한 번에 하나만 (갱신 토큰이 바뀌므로)
    refresh_lock: Mutex<()>,
    cancel: AtomicBool,
}

impl ChatGpt {
    pub fn load(dir: &Path) -> Arc<ChatGpt> {
        let meta: Meta = std::fs::read(dir.join("ai.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let creds: Option<Creds> = std::fs::read(dir.join("chatgpt.dat"))
            .ok()
            .and_then(|b| unprotect(&b))
            .and_then(|b| serde_json::from_slice(&b).ok())
            .filter(|c: &Creds| !c.refresh_token.is_empty());
        let me = ChatGpt {
            dir: dir.to_path_buf(),
            st: Mutex::new(State { meta, creds, waiting: false, last_error: None, just_signed_in: false }),
            refresh_lock: Mutex::new(()),
            cancel: AtomicBool::new(false),
        };
        {
            let mut st = me.st.lock();
            if st.meta.host_id.is_empty() {
                // 이 PC 설치 번호 — UUIDv4
                let mut r = random_bytes(16);
                r[6] = (r[6] & 0x0f) | 0x40;
                r[8] = (r[8] & 0x3f) | 0x80;
                let h: String = r.iter().map(|b| format!("{b:02x}")).collect();
                st.meta.host_id = format!("urn:uuid:{}-{}-{}-{}-{}", &h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..]);
                let m = st.meta.clone();
                drop(st);
                me.save_meta(&m);
            }
        }
        Arc::new(me)
    }

    fn save_meta(&self, m: &Meta) {
        let _ = std::fs::create_dir_all(&self.dir);
        if let Ok(b) = serde_json::to_vec_pretty(m) {
            let _ = write_atomic(&self.dir.join("ai.json"), &b);
        }
    }

    fn save_creds(&self, c: Option<&Creds>) {
        let path = self.dir.join("chatgpt.dat");
        match c {
            Some(c) => {
                let _ = std::fs::create_dir_all(&self.dir);
                if let Some(b) = serde_json::to_vec(c).ok().and_then(|b| protect(&b)) {
                    let _ = write_atomic(&path, &b);
                }
            }
            None => {
                let _ = std::fs::remove_file(&path);
            }
        }
    }

    pub fn view(&self) -> View {
        let st = self.st.lock();
        if st.waiting {
            return View::Waiting;
        }
        match &st.creds {
            Some(c) if !st.meta.needs_reauth => View::SignedIn { email: c.email.clone() },
            _ if st.meta.needs_reauth && !st.meta.email.is_empty() => View::NeedsReauth { email: st.meta.email.clone() },
            _ => View::SignedOut,
        }
    }

    pub fn signed_in(&self) -> bool {
        matches!(self.view(), View::SignedIn { .. })
    }

    /// 마지막 로그인 오류를 가져감 (한 번만)
    pub fn take_error(&self) -> Option<AiError> {
        self.st.lock().last_error.take()
    }

    /// 막 로그인했는지 (한 번만 참)
    pub fn take_just_signed_in(&self) -> bool {
        std::mem::take(&mut self.st.lock().just_signed_in)
    }

    pub fn model(&self) -> String {
        self.st.lock().meta.model.clone()
    }

    pub fn models(&self) -> Vec<(String, String)> {
        self.st.lock().meta.models.clone()
    }

    pub fn set_model(&self, slug: &str) {
        let m = {
            let mut st = self.st.lock();
            st.meta.model = slug.to_string();
            st.meta.clone()
        };
        self.save_meta(&m);
    }

    // ───────────── 로그인 ─────────────

    /// 브라우저로 로그인 시작 (뒤에서 기다림). `on_done` 은 끝나면 부름 (화면 다시 그리기용)
    pub fn start_sign_in(self: &Arc<Self>, on_done: impl Fn() + Send + 'static) {
        {
            let mut st = self.st.lock();
            if st.waiting {
                return;
            }
            st.waiting = true;
            st.last_error = None;
        }
        self.cancel.store(false, Ordering::SeqCst);
        let me = self.clone();
        std::thread::spawn(move || {
            let r = me.sign_in_flow(|url| {
                crate::platform::open_path(url);
            });
            let mut st = me.st.lock();
            st.waiting = false;
            match r {
                Ok(()) => st.just_signed_in = true,
                Err(e) => st.last_error = Some(e),
            }
            drop(st);
            on_done();
        });
    }

    pub fn cancel_sign_in(&self) {
        self.cancel.store(true, Ordering::SeqCst);
    }

    /// 로그인 전 과정 — `open` 은 로그인 주소를 브라우저로 여는 일
    fn sign_in_flow(&self, open: impl FnOnce(&str)) -> Result<(), AiError> {
        let (host_id, saved_client) = {
            let st = self.st.lock();
            (st.meta.host_id.clone(), st.meta.client_id.clone())
        };
        let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| AiError::Network(e.to_string()))?;
        let port = listener.local_addr().map_err(|e| AiError::Network(e.to_string()))?.port();
        let redirect = format!("http://127.0.0.1:{port}/auth/callback");
        let verifier = b64url(&random_bytes(32));
        let challenge = b64url(&sha256(verifier.as_bytes()));
        let state = b64url(&random_bytes(24));
        let nonce = b64url(&random_bytes(24));
        let first = saved_client.is_empty();
        let client_id = if first { "dynamic_agent_client".to_string() } else { saved_client.clone() };
        let mut params: Vec<(&str, String)> = vec![("client_id", client_id.clone())];
        if first {
            params.push(("agent_name_hint", APP_NAME.to_string()));
        } else {
            // 같은 계정으로 다시 로그인하도록 이메일을 미리 채움
            let email = self.st.lock().meta.email.clone();
            if !email.is_empty() {
                params.push(("login_hint", email));
            }
        }
        params.extend([
            ("ext_agent_host_id", host_id.clone()),
            ("response_type", "code".to_string()),
            ("redirect_uri", redirect.clone()),
            ("scope", SCOPES.to_string()),
            ("resource", RESOURCE.to_string()),
            ("state", state.clone()),
            ("nonce", nonce.clone()),
            ("code_challenge_method", "S256".to_string()),
            ("code_challenge", challenge),
        ]);
        let qs: Vec<String> = params.iter().map(|(k, v)| format!("{k}={}", pct(v))).collect();
        let url = format!("{}/api/accounts/authorize?{}", auth_base(), qs.join("&"));
        open(&url);
        let cb = self.wait_callback(&listener)?;
        // 상태값 먼저
        if get(&cb, "state") != Some(state.as_str()) {
            return Err(AiError::Other("state_mismatch".into(), "로그인 응답이 이 요청과 맞지 않아요".into()));
        }
        if let Some(e) = get(&cb, "error") {
            if e == "access_denied" {
                return Err(AiError::Cancelled);
            }
            if !first {
                // 받아 둔 앱 번호로 안 되면(다른 계정 등) 다음에는 새로 등록
                let m = {
                    let mut st = self.st.lock();
                    st.meta.client_id.clear();
                    st.meta.clone()
                };
                self.save_meta(&m);
            }
            return Err(AiError::Other(e.to_string(), get(&cb, "error_description").unwrap_or("").to_string()));
        }
        let code = get(&cb, "code").filter(|c| !c.is_empty()).ok_or_else(|| AiError::Other("no_code".into(), String::new()))?.to_string();
        // 처음 등록이면 새 앱 번호, 다시 로그인이면 같은 번호여야 함
        let issued = match get(&cb, "client_id") {
            Some(c) if !c.is_empty() && c != "dynamic_agent_client" => {
                if !first && c != saved_client {
                    return Err(AiError::Other("client_mismatch".into(), "다른 앱 번호로 돌아왔어요".into()));
                }
                c.to_string()
            }
            _ if !first => saved_client.clone(),
            _ => return Err(AiError::Other("no_client_id".into(), "앱 번호를 받지 못했어요".into())),
        };
        let base = auth_base();
        let ag = agent(&base);
        let resp = ag
            .post(&format!("{base}/api/accounts/oauth/token"))
            .send_form([
                ("grant_type", "authorization_code"),
                ("client_id", issued.as_str()),
                ("code", code.as_str()),
                ("code_verifier", verifier.as_str()),
                ("redirect_uri", redirect.as_str()),
                ("resource", RESOURCE),
            ])
            .map_err(net_err)?;
        let status = resp.status().as_u16();
        let body = resp.into_body().read_to_string().map_err(net_err)?;
        if status != 200 {
            let (c, m) = error_of(&body);
            return Err(AiError::Other(if c.is_empty() { format!("HTTP {status}") } else { c }, m));
        }
        let tok: Value = serde_json::from_str(&body).map_err(|e| AiError::Other("bad_token".into(), e.to_string()))?;
        let scopes = tok["scope"].as_str().unwrap_or("").to_string();
        let id_token = tok["id_token"].as_str().unwrap_or("").to_string();
        let claims = self.check_id_token(&id_token, &issued, &nonce)?;
        // 이름은 맞아도 플랜 사용 허락이 없으면 쓸 수 없음
        let granted = scopes.split_whitespace().any(|s| s == PLAN_SCOPE);
        let email = claims["email"].as_str().unwrap_or("").to_string();
        let t = now();
        let c = Creds {
            email: email.clone(),
            issuer: claims["iss"].as_str().unwrap_or("").to_string(),
            subject: claims["sub"].as_str().unwrap_or("").to_string(),
            client_id: issued.clone(),
            ext_agent_host_id: host_id,
            id_token,
            access_token: tok["access_token"].as_str().unwrap_or("").to_string(),
            refresh_token: tok["refresh_token"].as_str().unwrap_or("").to_string(),
            token_type: tok["token_type"].as_str().unwrap_or("Bearer").to_string(),
            expires_at: t + tok["expires_in"].as_u64().unwrap_or(3600),
            earliest_refresh_at: tok["earliest_refresh_at"].as_u64().unwrap_or(0),
            scopes,
            saved_at: t,
        };
        // 앱 번호는 플랜 허락과 상관없이 기억 (다음 로그인에 씀)
        let meta = {
            let mut st = self.st.lock();
            st.meta.client_id = issued;
            st.meta.email = email;
            st.meta.needs_reauth = false;
            st.meta.clone()
        };
        self.save_meta(&meta);
        if !granted || c.access_token.is_empty() || c.refresh_token.is_empty() {
            return Err(AiError::PlanNotGranted);
        }
        self.save_creds(Some(&c));
        self.st.lock().creds = Some(c);
        // 모델 목록은 뒤에서 (실패해도 로그인은 성공)
        let _ = self.refresh_models();
        Ok(())
    }

    /// PC 안 주소로 돌아오는 로그인 응답을 기다림
    fn wait_callback(&self, listener: &TcpListener) -> Result<Vec<(String, String)>, AiError> {
        listener.set_nonblocking(true).map_err(|e| AiError::Network(e.to_string()))?;
        let t0 = Instant::now();
        loop {
            if self.cancel.load(Ordering::SeqCst) {
                return Err(AiError::Cancelled);
            }
            if t0.elapsed() > SIGN_IN_WAIT {
                return Err(AiError::Other("timeout".into(), "로그인을 10분 안에 마치지 않았어요".into()));
            }
            match listener.accept() {
                Ok((stream, _)) => {
                    if let Some(kv) = handle_callback(stream) {
                        return Ok(kv);
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(80)),
                Err(e) => return Err(AiError::Network(e.to_string())),
            }
        }
    }

    /// 신분 토큰 확인 — 서명(공개 키), 발급처, 받는 쪽, 만료, 일회용 값
    fn check_id_token(&self, jwt: &str, client_id: &str, nonce: &str) -> Result<Value, AiError> {
        let bad = |m: &str| AiError::Other("bad_id_token".into(), m.to_string());
        let parts: Vec<&str> = jwt.split('.').collect();
        if parts.len() != 3 {
            return Err(bad("형식"));
        }
        let header: Value = b64url_decode(parts[0]).and_then(|b| serde_json::from_slice(&b).ok()).ok_or_else(|| bad("머리"))?;
        let claims: Value = b64url_decode(parts[1]).and_then(|b| serde_json::from_slice(&b).ok()).ok_or_else(|| bad("내용"))?;
        let base = auth_base();
        if !is_test_server(&base) {
            if header["alg"].as_str() != Some("RS256") {
                return Err(bad("서명 방식"));
            }
            let sig = b64url_decode(parts[2]).ok_or_else(|| bad("서명"))?;
            let kid = header["kid"].as_str().unwrap_or("");
            let resp = agent(&base).get(&format!("{base}/.well-known/jwks.json")).call().map_err(net_err)?;
            let body = resp.into_body().read_to_string().map_err(net_err)?;
            let jwks: Value = serde_json::from_str(&body).map_err(|_| bad("공개 키 목록"))?;
            let key = jwks["keys"]
                .as_array()
                .and_then(|ks| ks.iter().find(|k| k["kid"].as_str() == Some(kid) || kid.is_empty()))
                .ok_or_else(|| bad("공개 키 없음"))?;
            let n = key["n"].as_str().and_then(b64url_decode).ok_or_else(|| bad("공개 키 n"))?;
            let e = key["e"].as_str().and_then(b64url_decode).ok_or_else(|| bad("공개 키 e"))?;
            let pk = ring::signature::RsaPublicKeyComponents { n: &n, e: &e };
            let signed = format!("{}.{}", parts[0], parts[1]);
            pk.verify(&ring::signature::RSA_PKCS1_2048_8192_SHA256, signed.as_bytes(), &sig).map_err(|_| bad("서명이 맞지 않음"))?;
            if claims["iss"].as_str() != Some(AUTH_BASE) {
                return Err(bad("발급처"));
            }
        }
        let aud_ok = match &claims["aud"] {
            Value::String(a) => a == client_id,
            Value::Array(v) => v.iter().any(|a| a.as_str() == Some(client_id)),
            _ => false,
        };
        if !aud_ok {
            return Err(bad("받는 쪽"));
        }
        if claims["exp"].as_u64().unwrap_or(0) + 300 < now() {
            return Err(bad("만료"));
        }
        if claims["nonce"].as_str() != Some(nonce) {
            return Err(bad("일회용 값"));
        }
        Ok(claims)
    }

    /// 로그아웃 — 갱신 토큰을 무르고(되는 대로) PC의 토큰을 지움. 앱 번호·PC 번호는 남김
    pub fn sign_out(self: &Arc<Self>) {
        let c = {
            let mut st = self.st.lock();
            st.meta.needs_reauth = false;
            let m = st.meta.clone();
            drop(st);
            self.save_meta(&m);
            self.st.lock().creds.take()
        };
        self.save_creds(None);
        if let Some(c) = c {
            let base = auth_base();
            std::thread::spawn(move || {
                let ag = agent(&base);
                // 무르는 주소는 공개 설정에서 (없으면 기본 주소)
                let ep = ag
                    .get(&format!("{base}/.well-known/openid-configuration"))
                    .call()
                    .ok()
                    .and_then(|r| r.into_body().read_to_string().ok())
                    .and_then(|b| serde_json::from_str::<Value>(&b).ok())
                    .and_then(|v| v["revocation_endpoint"].as_str().map(|s| s.to_string()))
                    .unwrap_or_else(|| format!("{base}/api/accounts/oauth/revoke"));
                for wait in [0u64, 2, 6] {
                    std::thread::sleep(Duration::from_secs(wait));
                    let r = ag.post(&ep).send_form([
                        ("token", c.refresh_token.as_str()),
                        ("token_type_hint", "refresh_token"),
                        ("client_id", c.client_id.as_str()),
                    ]);
                    match r {
                        Ok(resp) if resp.status().as_u16() < 500 => break,
                        _ => continue,
                    }
                }
            });
        }
    }

    // ───────────── 토큰 ─────────────

    /// 쓸 수 있는 접근 토큰 (곧 만료면 갱신)
    fn access_token(&self, force: bool) -> Result<String, AiError> {
        let _g = self.refresh_lock.lock();
        let c = {
            let st = self.st.lock();
            if st.meta.needs_reauth {
                return Err(AiError::NeedsReauth);
            }
            st.creds.clone().ok_or(AiError::NotSignedIn)?
        };
        let t = now();
        let due = force || t + 120 >= c.expires_at;
        if !due || (!force && c.earliest_refresh_at > t && t < c.expires_at) {
            return Ok(c.access_token);
        }
        let base = auth_base();
        let resp = agent(&base)
            .post(&format!("{base}/api/accounts/oauth/token"))
            .send_form([
                ("grant_type", "refresh_token"),
                ("client_id", c.client_id.as_str()),
                ("refresh_token", c.refresh_token.as_str()),
                ("resource", RESOURCE),
            ])
            .map_err(net_err)?;
        let status = resp.status().as_u16();
        let body = resp.into_body().read_to_string().map_err(net_err)?;
        if status != 200 {
            let (code, msg) = error_of(&body);
            if TERMINAL_REFRESH.contains(&code.as_str()) {
                // 토큰은 버리고 앱 번호로 다시 로그인하게
                let m = {
                    let mut st = self.st.lock();
                    st.creds = None;
                    st.meta.needs_reauth = true;
                    st.meta.clone()
                };
                self.save_meta(&m);
                self.save_creds(None);
                return Err(AiError::NeedsReauth);
            }
            // 잠깐의 장애로는 토큰을 지우지 않음
            return Err(if status >= 500 { AiError::Unavailable } else { AiError::Other(if code.is_empty() { format!("HTTP {status}") } else { code }, msg) });
        }
        let tok: Value = serde_json::from_str(&body).map_err(|e| AiError::Other("bad_token".into(), e.to_string()))?;
        let mut n = c;
        if let Some(a) = tok["access_token"].as_str() {
            n.access_token = a.to_string();
        }
        if let Some(r) = tok["refresh_token"].as_str().filter(|r| !r.is_empty()) {
            n.refresh_token = r.to_string();
        }
        if let Some(i) = tok["id_token"].as_str().filter(|r| !r.is_empty()) {
            n.id_token = i.to_string();
        }
        if let Some(s) = tok["scope"].as_str() {
            n.scopes = s.to_string();
        }
        n.expires_at = t + tok["expires_in"].as_u64().unwrap_or(3600);
        n.earliest_refresh_at = tok["earliest_refresh_at"].as_u64().unwrap_or(0);
        n.saved_at = t;
        self.save_creds(Some(&n));
        let a = n.access_token.clone();
        self.st.lock().creds = Some(n);
        Ok(a)
    }

    // ───────────── 부르기 ─────────────

    /// 계정에서 쓸 수 있는 모델 목록을 받아 둠 → (번호, 이름)
    pub fn refresh_models(&self) -> Result<Vec<(String, String)>, AiError> {
        let tok = self.access_token(false)?;
        let base = api_base();
        let resp = agent(&base).get(&format!("{base}/models")).header("Authorization", &format!("Bearer {tok}")).call().map_err(net_err)?;
        let status = resp.status().as_u16();
        let body = resp.into_body().read_to_string().map_err(net_err)?;
        if status != 200 {
            let (c, m) = error_of(&body);
            return Err(map_error(status, &c, &m));
        }
        let v: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
        let mut list: Vec<(String, String)> = Vec::new();
        if let Some(ms) = v["models"].as_array() {
            for m in ms {
                if m["visibility"].as_str().map(|s| s == "list").unwrap_or(true) {
                    if let Some(slug) = m["slug"].as_str() {
                        list.push((slug.to_string(), m["display_name"].as_str().unwrap_or(slug).to_string()));
                    }
                }
            }
        } else if let Some(ms) = v["data"].as_array() {
            for m in ms {
                if let Some(id) = m["id"].as_str() {
                    list.push((id.to_string(), id.to_string()));
                }
            }
        }
        let meta = {
            let mut st = self.st.lock();
            st.meta.models = list.clone();
            if !list.iter().any(|(s, _)| *s == st.meta.model) {
                st.meta.model = pick_model(&list).unwrap_or_default();
            }
            st.meta.clone()
        };
        self.save_meta(&meta);
        Ok(list)
    }

    /// 질문 하나 보내고 글로 된 답을 받음 (질문 글만 보냄)
    pub fn ask(&self, instructions: &str, question: &str) -> Result<String, AiError> {
        if self.model().is_empty() {
            self.refresh_models()?;
        }
        let model = self.model();
        if model.is_empty() {
            return Err(AiError::Other("no_model".into(), "쓸 수 있는 모델이 없어요".into()));
        }
        let body = json!({
            "model": model,
            "instructions": instructions,
            "input": [{ "role": "user", "content": [{ "type": "input_text", "text": question }] }],
            "store": false,
            "stream": true,
        });
        let mut tok = self.access_token(false)?;
        let mut tries = 0;
        loop {
            tries += 1;
            match self.respond(&tok, &body) {
                Err((401, _)) if tries == 1 => {
                    // 토큰을 한 번 갱신해 다시 (갱신이 끝내 안 되면 다시 로그인)
                    tok = self.access_token(true)?;
                }
                Err((_, AiError::Unavailable)) if tries == 1 => std::thread::sleep(Duration::from_millis(1500)),
                Err((_, e)) => return Err(e),
                Ok(t) => return Ok(t),
            }
        }
    }

    /// Responses 요청 (흐름으로 받음) → 답 글. 오류는 (HTTP 상태, 오류)
    fn respond(&self, tok: &str, body: &Value) -> Result<String, (u16, AiError)> {
        let base = api_base();
        let resp = agent(&base)
            .post(&format!("{base}/responses"))
            .header("Authorization", &format!("Bearer {tok}"))
            .header("Content-Type", "application/json")
            .header("Accept", "text/event-stream")
            .send(body.to_string())
            .map_err(|e| (0, net_err(e)))?;
        let status = resp.status().as_u16();
        if status != 200 {
            let text = resp.into_body().read_to_string().unwrap_or_default();
            let (c, m) = error_of(&text);
            return Err((status, map_error(status, &c, &m)));
        }
        read_stream(resp.into_body().into_reader()).map_err(|e| (status, e))
    }
}

/// 가볍고 빠른 모델을 먼저 (Luna·mini 계열), 없으면 첫째
pub fn pick_model(list: &[(String, String)]) -> Option<String> {
    for key in ["luna", "mini", "spark", "terra", "sol"] {
        if let Some((s, _)) = list.iter().find(|(s, _)| s.to_lowercase().contains(key)) {
            return Some(s.clone());
        }
    }
    list.first().map(|(s, _)| s.clone())
}

/// 서버가 흘려 보내는 응답(SSE)을 읽어 답 글을 모음
pub fn read_stream(r: impl Read) -> Result<String, AiError> {
    let rd = BufReader::new(r);
    let mut text = String::new();
    let mut data = String::new();
    let mut done = false;
    let mut final_text: Option<String> = None;
    let handle = |data: &str, text: &mut String, done: &mut bool, final_text: &mut Option<String>| -> Result<(), AiError> {
        if data.is_empty() || data == "[DONE]" {
            return Ok(());
        }
        let v: Value = match serde_json::from_str(data) {
            Ok(v) => v,
            Err(_) => return Ok(()),
        };
        match v["type"].as_str().unwrap_or("") {
            "response.output_text.delta" => text.push_str(v["delta"].as_str().unwrap_or("")),
            "response.output_text.done" => {
                if let Some(t) = v["text"].as_str() {
                    *final_text = Some(t.to_string());
                }
            }
            "response.completed" => {
                *done = true;
                if final_text.is_none() && text.is_empty() {
                    // 조각이 없었으면 완성본에서 글을 모음
                    let mut s = String::new();
                    for o in v["response"]["output"].as_array().into_iter().flatten() {
                        for c in o["content"].as_array().into_iter().flatten() {
                            if let Some(t) = c["text"].as_str() {
                                s.push_str(t);
                            }
                        }
                    }
                    *final_text = Some(s);
                }
            }
            "response.failed" | "response.incomplete" | "error" => {
                let e = if v["response"]["error"].is_object() {
                    &v["response"]["error"]
                } else if v["error"].is_object() {
                    &v["error"]
                } else {
                    &v
                };
                let code = e["code"].as_str().unwrap_or("response_failed");
                let msg = e["message"].as_str().unwrap_or("");
                return Err(map_error(0, code, msg));
            }
            _ => {}
        }
        Ok(())
    };
    for line in rd.lines() {
        let line = line.map_err(|e| AiError::Network(e.to_string()))?;
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            handle(&data, &mut text, &mut done, &mut final_text)?;
            data.clear();
            if done {
                break;
            }
            continue;
        }
        if let Some(d) = line.strip_prefix("data:") {
            if !data.is_empty() {
                data.push('\n');
            }
            data.push_str(d.trim_start());
        }
    }
    if !data.is_empty() {
        handle(&data, &mut text, &mut done, &mut final_text)?;
    }
    if !done {
        // 완료 신호 없이 끊기면 성공으로 치지 않음
        return Err(AiError::Network("응답이 중간에 끊겼어요".into()));
    }
    Ok(final_text.filter(|t| !t.is_empty()).unwrap_or(text))
}

/// 로그인 응답 하나 처리 → 콜백 주소면 (이름, 값) 목록
fn handle_callback(mut s: TcpStream) -> Option<Vec<(String, String)>> {
    let _ = s.set_nonblocking(false);
    let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
    let mut buf = [0u8; 8192];
    let mut req = Vec::new();
    while !req.windows(4).any(|w| w == b"\r\n\r\n") && req.len() < 64 * 1024 {
        match s.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => req.extend_from_slice(&buf[..n]),
            Err(_) => break,
        }
    }
    let head = String::from_utf8_lossy(&req);
    let line = head.lines().next().unwrap_or("");
    let mut it = line.split_whitespace();
    let (method, target) = (it.next().unwrap_or(""), it.next().unwrap_or(""));
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    if method != "GET" || path != "/auth/callback" {
        let _ = s.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        return None;
    }
    let kv = parse_query(query);
    let ok = get(&kv, "code").is_some() && get(&kv, "error").is_none();
    let (title, msg) = if ok {
        ("ChatGPT 연결 완료", "깃털파인더로 돌아가세요. 이 창은 닫아도 돼요.")
    } else {
        ("ChatGPT 연결이 끝나지 않았어요", "깃털파인더로 돌아가 다시 해 보세요. 이 창은 닫아도 돼요.")
    };
    let page = format!(
        "<!doctype html><html lang=\"ko\"><head><meta charset=\"utf-8\"><title>깃털파인더</title>\
<style>body{{font-family:Pretendard,'Malgun Gothic',sans-serif;background:#f4f5f7;display:flex;align-items:center;justify-content:center;height:100vh;margin:0}}\
.c{{background:#fff;border-radius:18px;padding:40px 48px;box-shadow:0 8px 30px rgba(0,0,0,.08);text-align:center}}h1{{font-size:22px;margin:0 0 10px}}p{{color:#6b7684;margin:0}}</style>\
</head><body><div class=\"c\"><h1>{title}</h1><p>{msg}</p></div></body></html>"
    );
    let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", page.len(), page);
    let _ = s.flush();
    Some(kv)
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn helpers() {
        assert!(is_test_server("http://127.0.0.1:18923"));
        assert!(is_test_server("http://localhost/v1"));
        assert!(!is_test_server("http://127.0.0.1.evil.example"));
        assert!(!is_test_server("https://auth.openai.com"));
        assert_eq!(b64url(b""), "");
        assert_eq!(b64url(b"f"), "Zg");
        assert_eq!(b64url(b"fo"), "Zm8");
        assert_eq!(b64url(b"foo"), "Zm9v");
        assert_eq!(b64url(&[0xfb, 0xff]), "-_8");
        for n in 0..40u8 {
            let d: Vec<u8> = (0..n).map(|i| i.wrapping_mul(37)).collect();
            assert_eq!(b64url_decode(&b64url(&d)).unwrap(), d);
        }
        assert_eq!(b64url_decode("Zm9vYg==").unwrap(), b"foob");
        // RFC 7636 부록 B
        assert_eq!(b64url(&sha256(b"dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk")), "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
        assert_eq!(pct("a b/가"), "a%20b%2F%EA%B0%80");
        assert_eq!(pct_decode("a%20b%2F%EA%B0%80+c"), "a b/가 c");
        assert_eq!(pct_decode("100%"), "100%");
        let kv = parse_query("code=abc&state=x%2By&client_id=oaiapp_1");
        assert_eq!(get(&kv, "state"), Some("x+y"));
        assert_eq!(pick_model(&[("gpt-6.1-sol".into(), "Sol".into()), ("gpt-6.1-luna".into(), "Luna".into())]).as_deref(), Some("gpt-6.1-luna"));
        assert_eq!(map_error(429, "subscription_sharing_usage_limit_exceeded", ""), AiError::UsageLimit);
        assert_eq!(map_error(403, "subscription_sharing_user_not_eligible", ""), AiError::NotEligible);
        assert_eq!(error_of(r#"{"error":{"code":"x","message":"y"}}"#), ("x".into(), "y".into()));
        assert_eq!(error_of(r#"{"error":"invalid_grant","error_description":"no"}"#), ("invalid_grant".into(), "no".into()));
        assert_eq!(error_of(r#"{"detail":"blocked"}"#), ("".into(), "blocked".into()));
    }

    #[test]
    fn stream() {
        let ok = "event: response.created\ndata: {\"type\":\"response.created\"}\n\n\
data: {\"type\":\"response.output_text.delta\",\"delta\":\"{\\\"a\\\":\"}\n\n\
data: {\"type\":\"response.output_text.delta\",\"delta\":\"1}\"}\n\n\
data: {\"type\":\"response.completed\",\"response\":{}}\n\n";
        assert_eq!(read_stream(ok.as_bytes()).unwrap(), "{\"a\":1}");
        let only_final = "data: {\"type\":\"response.completed\",\"response\":{\"output\":[{\"content\":[{\"type\":\"output_text\",\"text\":\"hi\"}]}]}}\n\n";
        assert_eq!(read_stream(only_final.as_bytes()).unwrap(), "hi");
        let failed = "data: {\"type\":\"response.failed\",\"response\":{\"error\":{\"code\":\"subscription_sharing_usage_limit_exceeded\",\"message\":\"x\"}}}\n\n";
        assert_eq!(read_stream(failed.as_bytes()), Err(AiError::UsageLimit));
        let cut = "data: {\"type\":\"response.output_text.delta\",\"delta\":\"ab\"}\n\n";
        assert!(matches!(read_stream(cut.as_bytes()), Err(AiError::Network(_))));
    }

    /// 아주 작은 모의 서버 — 요청마다 `route` 가 (상태, 본문) 을 정함
    pub fn mock(route: impl Fn(&str, &str, &str) -> (u16, String) + Send + 'static) -> (String, mpsc::Receiver<String>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = format!("http://{}", l.local_addr().unwrap());
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            for s in l.incoming() {
                let Ok(mut s) = s else { continue };
                let mut r = BufReader::new(s.try_clone().unwrap());
                let mut line = String::new();
                if r.read_line(&mut line).is_err() {
                    continue;
                }
                let mut len = 0usize;
                loop {
                    let mut h = String::new();
                    if r.read_line(&mut h).is_err() || h.trim().is_empty() {
                        break;
                    }
                    if let Some(v) = h.to_lowercase().strip_prefix("content-length:") {
                        len = v.trim().parse().unwrap_or(0);
                    }
                }
                let mut body = vec![0u8; len];
                let _ = r.read_exact(&mut body);
                let body = String::from_utf8_lossy(&body).to_string();
                let mut it = line.split_whitespace();
                let (m, p) = (it.next().unwrap_or("").to_string(), it.next().unwrap_or("").to_string());
                let _ = tx.send(format!("{m} {p} {body}"));
                let (st, out) = route(&m, &p, &body);
                let ctype = if out.starts_with("data:") || out.starts_with("event:") { "text/event-stream" } else { "application/json" };
                let _ = write!(s, "HTTP/1.1 {st} X\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{out}", out.len());
            }
        });
        (addr, rx)
    }

    /// 모의 서버로 로그인 → 모델 목록 → 질문 → 토큰 갱신·오류까지
    #[test]
    fn sign_in_and_ask_against_mock() {
        let _g = crate::content::ocr::TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let nonce_cell: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));
        let n2 = nonce_cell.clone();
        let calls = Arc::new(Mutex::new(0u32));
        let c2 = calls.clone();
        let (base, rx) = mock(move |m, p, body| {
            let claims = json!({"iss":"test","aud":"oaiapp_test","sub":"user-1","email":"me@example.com","exp": now() + 3600, "nonce": *n2.lock()});
            let idt = format!("{}.{}.sig", b64url(br#"{"alg":"RS256"}"#), b64url(claims.to_string().as_bytes()));
            match (m, p.split('?').next().unwrap_or("")) {
                ("POST", "/api/accounts/oauth/token") if body.contains("grant_type=authorization_code") => {
                    assert!(body.contains("code_verifier=") && body.contains("client_id=oaiapp_test"));
                    (200, json!({"access_token":"AT1","refresh_token":"RT1","id_token":idt,"token_type":"Bearer","expires_in":3600,"scope":SCOPES}).to_string())
                }
                ("POST", "/api/accounts/oauth/token") => {
                    assert!(body.contains("grant_type=refresh_token") && body.contains("refresh_token=RT1"));
                    (200, json!({"access_token":"AT2","refresh_token":"RT2","expires_in":3600,"scope":SCOPES}).to_string())
                }
                ("GET", "/v1/models") => (200, json!({"models":[{"slug":"gpt-x-sol","display_name":"Sol","visibility":"list"},{"slug":"gpt-x-luna","display_name":"Luna","visibility":"list"},{"slug":"hidden","visibility":"hide"}]}).to_string()),
                ("POST", "/v1/responses") => {
                    let mut c = c2.lock();
                    *c += 1;
                    match *c {
                        // 첫 질문: 토큰 만료처럼 401 → 갱신 뒤 다시
                        1 => (401, json!({"error":{"code":"token_expired","message":"x"}}).to_string()),
                        2 => {
                            assert!(body.contains("\"store\":false") && body.contains("\"stream\":true") && body.contains("gpt-x-luna"));
                            (200, "data: {\"type\":\"response.output_text.delta\",\"delta\":\"좋아요\"}\n\ndata: {\"type\":\"response.completed\",\"response\":{}}\n\n".to_string())
                        }
                        _ => (429, json!({"error":{"code":"subscription_sharing_usage_limit_exceeded","message":"limit"}}).to_string()),
                    }
                }
                _ => (404, String::new()),
            }
        });
        std::env::set_var("FF_OPENAI_AUTH", &base);
        std::env::set_var("FF_OPENAI_API", format!("{base}/v1"));
        let dir = std::env::temp_dir().join(format!("ff-ai-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let g = ChatGpt::load(&dir);
        assert_eq!(g.view(), View::SignedOut);
        assert!(g.st.lock().meta.host_id.starts_with("urn:uuid:"));
        // 브라우저 대신: 로그인 주소를 읽고 그 주소의 돌아오는 곳으로 바로 응답을 보냄
        let n3 = nonce_cell.clone();
        let r = g.sign_in_flow(move |url| {
            assert!(url.contains("client_id=dynamic_agent_client") && url.contains("agent_name_hint=FeatherFind"));
            assert!(url.contains("code_challenge_method=S256") && url.contains("resource=https%3A%2F%2Fapi.openai.com%2Fv1"));
            assert!(url.contains("chatgpt.tokens.use.direct") && url.contains("ext_agent_host_id=urn%3Auuid%3A"));
            let kv = parse_query(url.split_once('?').unwrap().1);
            *n3.lock() = get(&kv, "nonce").unwrap().to_string();
            let redirect = get(&kv, "redirect_uri").unwrap().to_string();
            assert!(redirect.starts_with("http://127.0.0.1:") && redirect.ends_with("/auth/callback"));
            let state = get(&kv, "state").unwrap().to_string();
            std::thread::spawn(move || {
                let addr = redirect.trim_start_matches("http://").split('/').next().unwrap().to_string();
                let mut s = TcpStream::connect(addr).unwrap();
                let _ = write!(s, "GET /auth/callback?code=C1&state={}&client_id=oaiapp_test&scope=x HTTP/1.1\r\nHost: x\r\n\r\n", pct(&state));
                let mut out = String::new();
                let _ = s.read_to_string(&mut out);
                assert!(out.contains("ChatGPT 연결 완료"));
            });
        });
        assert_eq!(r, Ok(()));
        assert_eq!(g.view(), View::SignedIn { email: "me@example.com".into() });
        assert_eq!(g.model(), "gpt-x-luna");
        // 보관한 것이 다시 읽힘
        let g2 = ChatGpt::load(&dir);
        assert_eq!(g2.view(), View::SignedIn { email: "me@example.com".into() });
        assert_eq!(g2.st.lock().meta.client_id, "oaiapp_test");
        // 질문 — 401 뒤 갱신하고 다시
        assert_eq!(g2.ask("지시", "질문"), Ok("좋아요".into()));
        assert_eq!(g2.st.lock().creds.as_ref().unwrap().refresh_token, "RT2");
        // 사용량 한도
        assert_eq!(g2.ask("지시", "질문"), Err(AiError::UsageLimit));
        let seen: Vec<String> = rx.try_iter().collect();
        assert!(seen.iter().any(|s| s.starts_with("GET /v1/models")));
        // 로그아웃하면 토큰은 지우고 앱 번호는 남김
        g2.sign_out();
        assert_eq!(g2.view(), View::SignedOut);
        assert!(!dir.join("chatgpt.dat").exists());
        assert_eq!(ChatGpt::load(&dir).st.lock().meta.client_id, "oaiapp_test");
        std::env::remove_var("FF_OPENAI_AUTH");
        std::env::remove_var("FF_OPENAI_API");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
