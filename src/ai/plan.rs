//! 질문 → 검색 계획
//!
//! - 바로 해석(AI 없이): 날짜(작년·지난달·가을·2025년 3월)·종류(한글·엑셀·사진) 낱말을 조건으로 바꾸고 나머지 낱말로 찾음
//! - AI 해석: ChatGPT가 비슷한 말·줄임말까지 넣은 '낱말 묶음' 여러 개와 조건을 JSON으로 줌
//! - 계획은 '낱말 묶음마다 하나씩 검색해 합치기' — 묶음 안 낱말은 모두(그리고), 묶음끼리는 하나라도(또는)
//! - 개념(같은 뜻 표기 여러 개 + 중요도)은 찾은 파일마다 관련도(%)를 매길 때 씀

use super::spell;
use crate::cond;
use crate::query::Kind;
use serde_json::Value;

/// 질문 속 개념 하나 — 같은 뜻 표기들과 중요도(1~3)
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Concept {
    pub words: Vec<String>,
    pub w: u8,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Plan {
    /// 질문 속 개념 (관련도 계산용)
    pub concepts: Vec<Concept>,
    /// 낱말 묶음 (묶음 안은 모두 들어 있어야, 묶음끼리는 하나만 맞아도)
    pub queries: Vec<String>,
    pub exts: Vec<String>,
    pub kind: Kind,
    /// 수정한 날짜 (cond.rs 형식, 예: `2025.9~2025.11`)
    pub date: String,
    /// 크기 (예: `>10mb`)
    pub size: String,
    /// 무엇을 찾는지 한 줄
    pub note: String,
    /// AI가 만든 계획인지 (아니면 바로 해석)
    pub from_ai: bool,
}

impl Plan {
    /// 묶음마다 붙일 조건 글 (`ext:hwp;pdf date:2025.9~2025.11 …`)
    pub fn cond_text(&self) -> String {
        let mut c: Vec<String> = Vec::new();
        if !self.exts.is_empty() {
            c.push(format!("ext:{}", self.exts.join(";")));
        }
        if self.kind != Kind::All {
            c.push(format!("kind:{}", kind_key(self.kind)));
        }
        if !self.date.is_empty() {
            c.push(format!("date:{}", self.date));
        }
        if !self.size.is_empty() {
            c.push(format!("size:{}", self.size));
        }
        c.join(" ")
    }

    pub fn has_cond(&self) -> bool {
        !self.exts.is_empty() || self.kind != Kind::All || !self.date.is_empty() || !self.size.is_empty()
    }

    /// 엔진에 보낼 검색어들 — 낱말 묶음 + 조건. 낱말이 없으면 조건만 하나
    /// 뒤에 이름 낱말의 다른 표기(낱말 하나 묶음)와 비슷한 글자 찾기(`~낱말`)를 덧붙임 — 앞쪽 차례는 `queries` 와 같음
    pub fn variants(&self) -> Vec<String> {
        let c = self.cond_text();
        let join = |q: &str| if c.is_empty() { q.to_string() } else if q.is_empty() { c.clone() } else { format!("{q} {c}") };
        if self.queries.is_empty() {
            return if c.is_empty() { Vec::new() } else { vec![c.clone()] };
        }
        let mut v: Vec<String> = self.queries.iter().map(|q| join(q)).collect();
        v.extend(self.spell_extra().iter().map(|w| join(w)));
        v.extend(self.fuzzy_words().iter().map(|w| join(&format!("~{w}"))));
        v
    }

    /// 회사·기관 이름 같은 낱말 (표기를 바꿔 볼 것) — AI 계획은 중요도 3 개념, 바로 해석은 모든 낱말
    pub fn name_words(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for c in &self.concepts {
            if self.from_ai && c.w < 3 {
                continue;
            }
            for w in &c.words {
                if spell::is_name_like(w) && !out.iter().any(|x| spell::norm(x) == spell::norm(w)) {
                    out.push(w.clone());
                }
            }
        }
        out
    }

    /// 이름 낱말의 다른 표기 — 이미 있는 묶음과 겹치지 않는 것만 (10개까지)
    pub fn spell_extra(&self) -> Vec<String> {
        let have: Vec<String> = self.queries.iter().map(|q| spell::norm(q)).collect();
        let mut out: Vec<String> = Vec::new();
        for w in self.name_words() {
            for v in spell::variants(&w) {
                if !have.contains(&v) && !out.contains(&v) {
                    out.push(v);
                }
            }
        }
        out.truncate(10);
        out
    }

    /// 비슷한 글자로 이름을 찾을 낱말 — 이름 낱말과 그 한글 읽기 (4개까지, 자모 7개 이상)
    pub fn fuzzy_words(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let mut push = |w: String| {
            if crate::fuzzy::Pattern::new(&w).is_some() && !out.contains(&w) && out.len() < 4 {
                out.push(w);
            }
        };
        for w in self.name_words() {
            let n = spell::norm(&w);
            let other = spell::script_swap(&n);
            push(n);
            if let Some(o) = other {
                push(o);
            }
        }
        out
    }

    /// 화면에 보일 조건들 (이름, 값)
    pub fn cond_labels(&self, now: u64) -> Vec<(&'static str, String)> {
        let mut out = Vec::new();
        if !self.date.is_empty() {
            if let Some((a, b)) = cond::parse_date_cond(&self.date, now) {
                out.push(("날짜", cond::date_label(a, b)));
            }
        }
        if !self.exts.is_empty() {
            out.push(("확장자", self.exts.join("·")));
        }
        if self.kind != Kind::All {
            out.push(("종류", self.kind.label().to_string()));
        }
        if !self.size.is_empty() {
            if let Some((lo, hi)) = cond::parse_size_cond(&self.size) {
                out.push(("크기", cond::size_label(lo, hi)));
            }
        }
        out
    }
}

fn kind_key(k: Kind) -> &'static str {
    match k {
        Kind::All => "",
        Kind::Doc => "doc",
        Kind::Folder => "folder",
        Kind::Image => "image",
        Kind::Video => "video",
        Kind::Audio => "audio",
        Kind::Archive => "archive",
        Kind::App => "app",
    }
}

/// 검색 낱말로 쓰지 않는 말 (뜻이 너무 넓거나 질문 말투)
const STOP: &[&str] = &[
    "파일", "문서", "자료", "서류", "어디", "어디야", "어디있지", "어디있어", "어딨지", "어딨어", "있지", "있어", "있나", "있었지",
    "있던", "있었던", "찾아줘", "찾아", "찾기", "찾고", "찾는", "줘", "좀", "그", "그거", "그것", "거", "것", "관련", "관련된",
    "관한", "대한", "했던", "한", "하던", "만든", "만들었던", "쓴", "썼던", "작성한", "작성했던", "받은", "받았던", "보낸",
    "보냈던", "정리한", "올린", "내가", "제가", "우리", "나", "내", "저번", "저번에", "예전", "예전에", "전에", "때", "쯤",
    "정도", "및", "그리고", "혹은", "또는", "에", "의", "중", "중에", "뭐", "뭐였지", "있는", "보여줘", "알려줘", "열어줘",
    "진행한", "진행했던", "진행하던", "처리한", "처리했던", "했었던", "되었던", "됐던", "된", "하는", "할", "주세요", "부탁해",
    "내용", "건", "등", "같은", "비슷한",
];

/// 낱말 끝에서 떼는 조사 (긴 것부터)
const PARTICLES: &[&str] = &[
    "이랑", "에서", "에게", "한테", "으로", "하고", "까지", "부터", "보다", "처럼", "에는", "에도", "이나", "을", "를", "은",
    "는", "랑", "로",
];

fn strip_particle(w: &str) -> &str {
    for p in PARTICLES {
        if let Some(r) = w.strip_suffix(p) {
            if r.chars().count() >= 2 {
                return r;
            }
        }
    }
    w
}

/// 날짜 낱말 → (해, 달, 계절) 조각
#[derive(Default)]
struct DateBits {
    year: Option<i64>,
    month: Option<u32>,
    /// 3·6·9·12 (봄·여름·가을·겨울의 첫 달)
    season: Option<u32>,
    /// 그대로 cond 로 넘길 말 (오늘·지난주·최근7일 …)
    word: Option<String>,
}

/// AI 없이 바로 해석
pub fn local(question: &str, now: u64) -> Plan {
    let today = cond::today(now);
    let (ty, tm, _) = cond::ymd(today);
    let mut plan = Plan::default();
    let mut d = DateBits::default();
    let mut words: Vec<String> = Vec::new();
    let mut exts: Vec<&str> = Vec::new();
    let clean: String = question.chars().map(|c| if c.is_alphanumeric() || c == '-' || c == '_' || c == '.' || c == ' ' { c } else { ' ' }).collect();
    let toks: Vec<&str> = clean.split_whitespace().collect();
    let mut i = 0;
    while i < toks.len() {
        let raw = toks[i].trim_matches('.');
        i += 1;
        if raw.is_empty() {
            continue;
        }
        let low = raw.to_lowercase();
        // 붙여 쓰거나 띄어 쓴 '이번 주'·'지난 달'·'최근 3개월'
        let next = toks.get(i).map(|s| s.to_lowercase()).unwrap_or_default();
        let joined = format!("{low}{next}");
        let w = strip_particle(&low);
        let wj = strip_particle(&joined);
        let w_noe = w.strip_suffix('에').filter(|r| r.chars().count() >= 1).unwrap_or(w);
        // 날짜
        match w_noe {
            "오늘" | "어제" | "그제" | "그저께" | "이번주" | "지난주" | "이번달" | "지난달" => {
                d.word = Some(w_noe.to_string());
                continue;
            }
            "올해" | "금년" => {
                d.year = Some(ty);
                continue;
            }
            "작년" | "지난해" => {
                d.year = Some(ty - 1);
                continue;
            }
            "재작년" => {
                d.year = Some(ty - 2);
                continue;
            }
            "봄" => {
                d.season = Some(3);
                continue;
            }
            "여름" => {
                d.season = Some(6);
                continue;
            }
            "가을" => {
                d.season = Some(9);
                continue;
            }
            "겨울" => {
                d.season = Some(12);
                continue;
            }
            _ => {}
        }
        if matches!(wj.strip_suffix('에').unwrap_or(wj), "이번주" | "지난주" | "이번달" | "지난달") && matches!(low.as_str(), "이번" | "지난") {
            d.word = Some(wj.strip_suffix('에').unwrap_or(wj).to_string());
            i += 1;
            continue;
        }
        if low == "최근" && !next.is_empty() {
            let cand = format!("최근{}", strip_particle(&next));
            if cond::parse_day_span(&cand, now).is_some() {
                d.word = Some(cand);
                i += 1;
                continue;
            }
        }
        if low.starts_with("최근") && cond::parse_day_span(w, now).is_some() {
            d.word = Some(w.to_string());
            continue;
        }
        if let Some(y) = w_noe.strip_suffix('년').and_then(|n| n.parse::<i64>().ok()) {
            if (1990..=2100).contains(&y) {
                d.year = Some(y);
                continue;
            }
            if (0..=99).contains(&y) {
                d.year = Some(2000 + y);
                continue;
            }
        }
        if let Some(m) = w_noe.strip_suffix('월').and_then(|n| n.parse::<u32>().ok()) {
            if (1..=12).contains(&m) {
                d.month = Some(m);
                continue;
            }
        }
        // 종류·확장자
        let ex: &[&str] = match w {
            "한글" | "한글파일" | "한컴" | "아래아한글" | "hwp" | "hwpx" => &["hwp", "hwpx"],
            "엑셀" | "엑셀파일" | "xlsx" | "xls" | "스프레드시트" => &["xlsx", "xls", "xlsm", "csv"],
            "피피티" | "ppt" | "pptx" | "파워포인트" | "발표자료" | "슬라이드" | "프레젠테이션" => &["pptx", "ppt"],
            "워드" | "docx" | "워드파일" => &["docx", "doc"],
            "pdf" | "피디에프" => &["pdf"],
            "csv" => &["csv"],
            "txt" | "메모장" | "텍스트" => &["txt"],
            _ => &[],
        };
        if !ex.is_empty() {
            for e in ex {
                if !exts.contains(e) {
                    exts.push(e);
                }
            }
            continue;
        }
        let k = match w {
            "사진" | "그림" | "이미지" | "캡처" | "캡쳐" | "스크린샷" => Kind::Image,
            "동영상" | "영상" | "비디오" => Kind::Video,
            "음악" | "노래" | "녹음" | "녹음파일" => Kind::Audio,
            "압축" | "압축파일" | "zip" => Kind::Archive,
            "폴더" => Kind::Folder,
            _ => Kind::All,
        };
        if k != Kind::All {
            plan.kind = k;
            continue;
        }
        if STOP.contains(&w) || STOP.contains(&low.as_str()) || w.chars().count() < 2 && !w.chars().all(|c| c.is_ascii_alphanumeric()) {
            continue;
        }
        if !words.iter().any(|x| x == w) {
            words.push(w.to_string());
        }
    }
    plan.exts = exts.iter().map(|s| s.to_string()).collect();
    plan.date = date_text(&d, ty, tm, now);
    if !words.is_empty() {
        // 바로 해석: 낱말을 모두(그리고) 한 묶음 + 낱말 하나씩 (자연어 검색은 관련도로 줄 세움) — 앞의 넷만
        words.truncate(4);
        plan.queries.push(words.join(" "));
        if words.len() > 1 {
            for w in &words {
                plan.queries.push(w.clone());
            }
        }
        plan.concepts = words.iter().map(|w| Concept { words: vec![w.clone()], w: 2 }).collect();
    }
    plan
}

/// 날짜 조각 → cond 형식 글
fn date_text(d: &DateBits, ty: i64, tm: u32, now: u64) -> String {
    if let Some(w) = &d.word {
        return w.clone();
    }
    match (d.year, d.month, d.season) {
        (None, None, None) => String::new(),
        (y, Some(m), _) => {
            // 해를 안 쓰면 올해, 아직 안 온 달이면 작년
            let y = y.unwrap_or(if m > tm { ty - 1 } else { ty });
            format!("{y}.{m}")
        }
        (y, None, Some(s)) => {
            // 해를 안 쓰면 가장 가까운 지난 철 — 겨울은 12월이 아니면 작년 12월부터
            let y = y.unwrap_or(if s == 12 {
                if tm == 12 {
                    ty
                } else {
                    ty - 1
                }
            } else if s > tm {
                ty - 1
            } else {
                ty
            });
            if s == 12 {
                format!("{y}.12~{}.2", y + 1)
            } else {
                format!("{y}.{s}~{y}.{}", s + 2)
            }
        }
        (Some(y), None, None) => {
            let _ = now;
            format!("{y}")
        }
    }
}

/// ChatGPT 에게 줄 지시 (오늘 날짜 포함)
pub fn instructions(now: u64) -> String {
    let today = cond::today(now);
    let (y, m, dd) = cond::ymd(today);
    let wd = ["월", "화", "수", "목", "금", "토", "일"][cond::weekday(today) as usize];
    format!(
        r#"너는 윈도 PC 파일 검색기 '깃털파인더'의 자연어 검색 도우미다. 사용자가 찾고 싶은 문서를 말로 설명하면, 검색 계획 JSON 하나만 답한다. 설명 문장이나 코드 블록 표시 없이 JSON만 쓴다.
오늘은 {y}년 {m}월 {dd}일 {wd}요일이다.

JSON 모양:
{{"concepts":[{{"words":["같은 뜻 표기", ...],"w":중요도}}, ...], "queries":["낱말 묶음", ...], "ext":["확장자", ...], "kind":"", "date":"", "size":"", "note":""}}

규칙:
- concepts: 질문 속 핵심 개념 2~5개. 개념마다 문서에 실제로 적혀 있을 표기(비슷한 말·줄임말·영문/한글 표기·공문에서 쓰는 말)를 1~6개 넣는다. 회사·기관 이름은 사용자가 쓴 표기가 틀렸을 수도 있으므로 영문 약자와 한글 읽기(YU↔와이유), 외래어 표기 차이(네트웍스↔네트워크↔네트웍), 법인 표기((주)·주식회사 없이)를 모두 넣는다. w는 중요도 1~3 (3=기관·회사·사람·사업 이름처럼 꼭 들어 있어야 할 말, 2=찾는 일·주제, 1=있으면 좋은 말). 찾은 문서의 관련도를 매길 때 쓴다.
- queries: 파일 이름이나 문서 본문에서 찾을 낱말 묶음 3~8개. 한 묶음 안 낱말은 모두 들어 있어야 찾히므로 묶음마다 1~3낱말로 짧게 쓴다. 묶음끼리는 '또는'이다. 핵심 개념 둘을 짝지은 묶음을 먼저 쓰고, 기관·회사·사업 이름처럼 드문 말은 그 말 하나로 된 묶음도 넣는다. 흔한 말(대표, 보고, 계획 등) 하나만으로 된 묶음은 넣지 않는다. 조사, '파일·문서·자료·찾아줘·진행했던' 같은 말, 날짜·종류·확장자를 뜻하는 말은 넣지 않는다. 낱말이 없으면 [].
- ext: 확장자(점 없이 소문자). 한글=hwp,hwpx / 엑셀=xlsx,xls / 파워포인트·발표자료=pptx,ppt / 워드=docx,doc / PDF=pdf. 문서 형식을 말하지 않았으면 [].
- kind: 확장자 대신 종류만 말했을 때 doc, image, video, audio, archive, folder 가운데 하나. 공문·보고서·보고자료·기안·계획서·회의록처럼 문서를 말하면 "doc". 아니면 "".
- date: 파일을 고친 때. YYYY.M.D~YYYY.M.D, YYYY.M~YYYY.M, YYYY.M, YYYY 가운데 하나로 쓴다. 봄=3~5월, 여름=6~8월, 가을=9~11월, 겨울=12~다음 해 2월. 해를 말하지 않으면 오늘을 기준으로 가장 가까운 지난 때로 본다. 언급이 없으면 "".
- size: 크기를 말했을 때만 (예: >10mb, <1mb, 1mb~10mb). 아니면 "".
- note: 무엇을 찾는지 한국어로 20자 안팎.

예) 질문: 작년 가을에 만든 투자심의 발표자료
{{"concepts":[{{"words":["투자심의","투자 심의위원회","투심"],"w":3}}],"queries":["투자심의","투자 심의위원회","투심"],"ext":["pptx","ppt","pdf"],"kind":"","date":"{py}.9~{py}.11","size":"","note":"{py}년 가을 투자심의 발표자료"}}

예) 질문: 한빛테크 대표 겸직 승인 받았던 공문
{{"concepts":[{{"words":["한빛테크","한빛 테크","Hanbit Tech"],"w":3}},{{"words":["겸직","겸업","겸임"],"w":3}},{{"words":["대표이사","대표자"],"w":2}},{{"words":["승인","허가","허락"],"w":1}}],"queries":["한빛테크 겸직","Hanbit Tech 겸직","겸직 대표이사","한빛테크 대표이사","한빛테크","Hanbit Tech"],"ext":[],"kind":"doc","date":"","size":"","note":"한빛테크 대표 겸직 승인 공문"}}"#,
        py = y - 1
    )
}

/// ChatGPT 답(JSON) → 계획. 이상한 값은 버림
pub fn from_ai(text: &str, now: u64) -> Option<Plan> {
    let a = text.find('{')?;
    let b = text.rfind('}')?;
    if b <= a {
        return None;
    }
    let v: Value = serde_json::from_str(&text[a..=b]).ok()?;
    let mut p = Plan { from_ai: true, ..Default::default() };
    for c in v["concepts"].as_array().into_iter().flatten() {
        let mut words: Vec<String> = Vec::new();
        for w in c["words"].as_array().into_iter().flatten().filter_map(|w| w.as_str()) {
            let w: String = w.trim().chars().take(30).collect();
            if !w.is_empty() && !words.contains(&w) && words.len() < 6 {
                words.push(w);
            }
        }
        let wt = c["w"].as_u64().unwrap_or(2).clamp(1, 3) as u8;
        if !words.is_empty() && p.concepts.len() < 6 {
            p.concepts.push(Concept { words, w: wt });
        }
    }
    for q in v["queries"].as_array().into_iter().flatten().filter_map(|q| q.as_str()) {
        // 검색어 문법 글자는 뺌 (따옴표·조건·빼기 표시)
        let words: Vec<String> = q
            .split_whitespace()
            .map(|w| w.trim_matches(|c: char| c == '"' || c == '\'' || c == ',' || c == '“' || c == '”'))
            .filter(|w| !w.is_empty() && !w.contains(':') && !w.starts_with('-') && !w.starts_with('!'))
            .take(4)
            .map(|w| w.to_string())
            .collect();
        let s = words.join(" ");
        if !s.is_empty() && !p.queries.contains(&s) && p.queries.len() < 8 {
            p.queries.push(s);
        }
    }
    for e in v["ext"].as_array().into_iter().flatten().filter_map(|e| e.as_str()) {
        if let Some(e) = cond::norm_ext(e) {
            if !p.exts.contains(&e) && p.exts.len() < 12 {
                p.exts.push(e);
            }
        }
    }
    p.kind = v["kind"].as_str().and_then(Kind::parse).unwrap_or(Kind::All);
    if p.kind != Kind::All && !p.exts.is_empty() {
        // 확장자가 있으면 그쪽이 더 좁음
        p.kind = Kind::All;
    }
    let date: String = v["date"].as_str().unwrap_or("").chars().filter(|c| !c.is_whitespace()).collect();
    if !date.is_empty() && cond::parse_date_cond(&date, now).is_some() {
        p.date = date;
    }
    let size: String = v["size"].as_str().unwrap_or("").chars().filter(|c| !c.is_whitespace()).collect();
    if !size.is_empty() && cond::parse_size_cond(&size).is_some() {
        p.size = size;
    }
    p.note = v["note"].as_str().unwrap_or("").chars().take(60).collect();
    if p.queries.is_empty() && !p.has_cond() {
        return None;
    }
    if p.concepts.is_empty() {
        // 개념을 안 주면 낱말마다 하나씩
        for q in &p.queries {
            for w in q.split_whitespace() {
                if !p.concepts.iter().any(|c| c.words[0] == w) {
                    p.concepts.push(Concept { words: vec![w.to_string()], w: 2 });
                }
            }
        }
        p.concepts.truncate(6);
    }
    Some(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    // 2026-12-28 (월) 12:00 KST
    fn now() -> u64 {
        (cond::day_start(cond::days_from_civil(2026, 12, 28)) + 12 * 3600) as u64
    }

    #[test]
    fn local_parse() {
        let n = now();
        let p = local("작년 가을에 고결이랑 한 기술이전 계약서 어디 있지?", n);
        assert_eq!(p.date, "2025.9~2025.11");
        assert_eq!(p.queries, vec!["고결 기술이전 계약서", "고결", "기술이전", "계약서"]);
        assert_eq!(p.concepts.len(), 3);
        assert_eq!(p.concepts[1], Concept { words: vec!["기술이전".into()], w: 2 });
        assert!(p.exts.is_empty() && p.kind == Kind::All);
        let p = local("지난달에 만든 투자심의 발표자료", n);
        assert_eq!(p.date, "지난달");
        assert_eq!(p.exts, vec!["pptx", "ppt"]);
        assert_eq!(p.queries, vec!["투자심의"]);
        let p = local("이번 주에 받은 엑셀 파일", n);
        assert_eq!(p.date, "이번주");
        assert_eq!(p.exts, vec!["xlsx", "xls", "xlsm", "csv"]);
        assert!(p.queries.is_empty());
        let p = local("2025년 3월 회의록 한글", n);
        assert_eq!(p.date, "2025.3");
        assert_eq!(p.exts, vec!["hwp", "hwpx"]);
        assert_eq!(p.queries, vec!["회의록"]);
        let p = local("최근 3개월 현장 사진", n);
        assert_eq!(p.date, "최근3개월");
        assert_eq!(p.kind, Kind::Image);
        assert_eq!(p.queries, vec!["현장"]);
        // 해를 안 쓴 겨울·아직 안 온 달
        assert_eq!(local("겨울 보고서", n).date, "2026.12~2027.2");
        let n_jan = (cond::day_start(cond::days_from_civil(2027, 1, 5)) + 3600) as u64;
        assert_eq!(local("11월 보고서", n_jan).date, "2026.11");
        assert_eq!(local("겨울 보고서", n_jan).date, "2026.12~2027.2");
        let n_jul = (cond::day_start(cond::days_from_civil(2026, 7, 5)) + 3600) as u64;
        assert_eq!(local("겨울 보고서", n_jul).date, "2025.12~2026.2");
        assert_eq!(local("가을 보고서", n_jul).date, "2025.9~2025.11");
        // 변환한 검색어가 실제로 조건으로 읽힘
        let p = local("작년 가을 한글 계약서", n);
        let v = p.variants();
        assert_eq!(v, vec!["계약서 ext:hwp;hwpx date:2025.9~2025.11"]);
        let q = crate::query::Query::parse(&v[0], false);
        assert!(q.date.is_some() && q.exts.len() == 2 && q.terms.len() == 1);
        assert!(local("", n).variants().is_empty());
    }

    #[test]
    fn ai_json() {
        let n = now();
        let p = from_ai(
            "```json\n{\"queries\":[\"고결 계약\",\"고결 기술이전\",\"\\\"SHIFT-R\\\" 계약\",\"고결 계약\",\"x:y\"],\"ext\":[\"HWP\",\".pdf\",\"bad.ext\"],\"kind\":\"doc\",\"date\":\"2025.9 ~ 2025.11\",\"size\":\"\",\"note\":\"작년 가을 고결 계약\"}\n```",
            n,
        )
        .unwrap();
        assert_eq!(p.queries, vec!["고결 계약", "고결 기술이전", "SHIFT-R 계약"]);
        assert_eq!(p.exts, vec!["hwp", "pdf"]);
        assert_eq!(p.kind, Kind::All);
        assert_eq!(p.date, "2025.9~2025.11");
        assert!(p.from_ai);
        // 개념을 안 주면 낱말마다
        assert_eq!(p.concepts.iter().map(|c| c.words[0].as_str()).collect::<Vec<_>>(), vec!["고결", "계약", "기술이전", "SHIFT-R"]);
        let labels = p.cond_labels(n);
        assert_eq!(labels[0], ("날짜", "2025.09.01 ~ 2025.11.30".to_string()));
        // 틀린 날짜·크기는 버림, 아무것도 없으면 계획 없음
        let p = from_ai(r#"{"queries":["회의록"],"date":"작년봄쯤","size":"크게"}"#, n).unwrap();
        assert!(p.date.is_empty() && p.size.is_empty());
        assert_eq!(from_ai(r#"{"queries":[],"ext":[]}"#, n), None);
        assert_eq!(from_ai("모르겠어요", n), None);
        let p = from_ai(r#"{"queries":[],"kind":"image","date":"2026.12"}"#, n).unwrap();
        assert_eq!(p.variants(), vec!["kind:image date:2026.12"]);
        assert!(instructions(n).contains("2026년 12월 28일 월요일") && instructions(n).contains("\"date\":\"2025.9~2025.11\""));
        // 개념 읽기 — 중요도는 1~3, 빈 표기는 버림
        let p = from_ai(
            r#"{"concepts":[{"words":["YU네트웍스","와이유네트웍스",""],"w":3},{"words":["겸직"],"w":9},{"words":[]},{"words":["대표이사"]}],"queries":["YU네트웍스 겸직","YU네트웍스"],"kind":"doc"}"#,
            n,
        )
        .unwrap();
        assert_eq!(p.concepts.len(), 3);
        assert_eq!(p.concepts[0].words, vec!["YU네트웍스", "와이유네트웍스"]);
        assert_eq!((p.concepts[0].w, p.concepts[1].w, p.concepts[2].w), (3, 3, 2));
        assert_eq!(p.kind, Kind::Doc);
        // 이름 낱말은 다른 표기 묶음과 비슷한 글자 찾기가 뒤에 붙음 (앞쪽은 queries 차례 그대로)
        let v = p.variants();
        assert_eq!(&v[..2], &["YU네트웍스 겸직 kind:doc".to_string(), "YU네트웍스 kind:doc".to_string()]);
        assert!(v.contains(&"yu네트워크 kind:doc".to_string()), "{v:?}");
        assert!(!v.contains(&"yu네트웍스 kind:doc".to_string()), "이미 있는 표기는 다시 넣지 않음: {v:?}");
        assert!(v.contains(&"와이유네트워크 kind:doc".to_string()), "{v:?}");
        assert!(v.contains(&"~yu네트웍스 kind:doc".to_string()) && v.contains(&"~와이유네트웍스 kind:doc".to_string()), "{v:?}");
        assert!(p.spell_extra().len() <= 10 && p.fuzzy_words().len() <= 4);
    }
}
