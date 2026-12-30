//! 문서 속 정보 찾기 — 질문이 무엇을 묻는지 알아내고, 찾은 문서에서 그 답을 뽑아 미리 보기에 보임
//!
//! - 질문에서 찾는 정보 종류를 알아냄: 연락처(휴대폰·전화·이메일·팩스·사업자등록번호)·금액·날짜·비율·주소·사람
//!   · '얼마·언제·누구'처럼 묻는 말과 '핸드폰·이메일'처럼 문서에 안 적혀 있을 수 있는 말은 검색 낱말에서 뺌
//!   · '사업비·기술료·결성일·지분율'처럼 문서에도 적혀 있을 말은 관련도·구절 찾기에만 씀
//! - 찾은 문서 본문에서
//!   · 질문 낱말이 가장 많이 모인 곳(구절)을 찾고 — 종류를 모르는 질문은 이 구절이 답
//!   · 그 종류의 값(번호·금액·날짜 …)을 모두 뽑아 그 구절에 가장 가까운 것을 답으로 고름
//!   (표에서는 이름 뒤에 그 사람 값이 오므로 뒤쪽을 앞쪽보다 가깝게 봄)
//! - PC 안에서만 계산함

/// 찾는 정보 종류
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Want {
    Mobile,
    Phone,
    Email,
    Fax,
    BizNo,
    Money,
    Date,
    Percent,
    Address,
    Person,
}

impl Want {
    pub fn label(self) -> &'static str {
        match self {
            Want::Mobile => "휴대폰 번호",
            Want::Phone => "전화번호",
            Want::Email => "이메일 주소",
            Want::Fax => "팩스 번호",
            Want::BizNo => "사업자등록번호",
            Want::Money => "금액",
            Want::Date => "날짜",
            Want::Percent => "비율",
            Want::Address => "주소",
            Want::Person => "사람",
        }
    }

    /// ChatGPT 계획 JSON 의 이름 (mobile·phone·email·fax·bizno·money·date·percent·address·person)
    pub fn from_key(k: &str) -> Option<Want> {
        Some(match k.trim().to_ascii_lowercase().as_str() {
            "mobile" | "cell" | "hp" => Want::Mobile,
            "phone" | "tel" => Want::Phone,
            "email" | "mail" => Want::Email,
            "fax" => Want::Fax,
            "bizno" | "business_no" | "biz" => Want::BizNo,
            "money" | "amount" | "price" => Want::Money,
            "date" | "period" | "when" => Want::Date,
            "percent" | "ratio" | "rate" => Want::Percent,
            "address" | "addr" => Want::Address,
            "person" | "name" | "who" => Want::Person,
            _ => return None,
        })
    }
}

/// 정보 낱말을 어떻게 쓸지
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// 검색·관련도에서 뺌 — 묻는 말투(얼마·언제)이거나 문서에 안 적혀 있을 수 있는 말(핸드폰·이메일)
    Drop,
    /// 문서에도 적혀 있을 말(사업비·결성일·지분율) — 관련도·구절 찾기 개념으로만 (꼭 들어 있어야 할 낱말은 아님)
    Soft,
}

/// 질문 낱말 하나가 찾는 정보를 뜻하는지 (조사는 떼고 줌)
pub fn intent_of(word: &str) -> Option<(Want, Role)> {
    let w = word.to_lowercase().replace(['.', '-', '_'], "");
    let w = w.as_str();
    use Role::*;
    use Want::*;
    // 묻는 말 (어미가 붙어도)
    for (p, want) in [("얼마", Money), ("언제", Date), ("며칠", Date), ("몇일", Date), ("누구", Person), ("누군", Person), ("몇프로", Percent), ("몇퍼센트", Percent)] {
        if w.starts_with(p) {
            return Some((want, Drop));
        }
    }
    Some(match w {
        "핸드폰" | "휴대폰" | "휴대전화" | "핸드폰번호" | "휴대폰번호" | "휴대전화번호" | "폰번호" | "휴대번호" | "hp" | "모바일" | "mobile" | "cell" => (Mobile, Drop),
        "전화번호" | "전화" | "연락처" | "번호" | "전번" | "연락번호" | "tel" | "phone" | "내선" | "내선번호" | "직통" | "직통번호" | "사무실번호" => (Phone, Drop),
        "이메일" | "메일" | "메일주소" | "이메일주소" | "email" | "mail" | "전자우편" | "전자메일" => (Email, Drop),
        "팩스" | "팩스번호" | "fax" => (Fax, Drop),
        "사업자등록번호" | "사업자번호" | "사업자등록" => (BizNo, Drop),
        "금액" | "가격" | "단가" | "비용" | "예산" | "예산액" | "사업비" | "총사업비" | "지원금" | "지원액" | "투자금" | "투자금액" | "투자액" | "출자금"
        | "출자액" | "기술료" | "계약금" | "계약금액" | "매출" | "매출액" | "보조금" | "총액" | "인건비" | "연봉" | "급여" | "수수료" | "임대료" | "보증금" | "월세"
        | "견적" | "견적가" | "몸값" | "가치" | "기업가치" | "평가액" => (Money, Soft),
        "날짜" | "일자" | "일시" | "일정" | "기한" | "마감" | "마감일" | "기간" | "개최일" | "결성일" | "설립일" | "계약일" | "계약기간" | "시작일" | "종료일"
        | "만료일" | "협약기간" | "사업기간" | "납기" | "제출일" | "접수기간" | "신청기간" => (Date, Soft),
        "지분율" | "비율" | "퍼센트" | "프로" | "수익률" | "이자율" | "금리" | "할인율" | "지분" | "점유율" | "성장률" | "경쟁률" | "달성률" => (Percent, Soft),
        "주소" | "소재지" | "주소지" | "본점" | "사업장" => (Address, Soft),
        "이름" | "성함" | "성명" => (Person, Drop),
        _ => return None,
    })
}

/// 질문 낱말 하나가 찾는 정보를 뜻하는지
#[cfg(test)]
pub fn want_of(word: &str) -> Option<Want> {
    intent_of(word).map(|x| x.0)
}

/// 찾은 정보 종류들 정리 — 더 좁은 말이 있으면 '전화번호·번호'는 그쪽으로
/// (핸드폰 전화번호 = 휴대폰 번호, 팩스 번호 = 팩스, 사업자 번호 = 사업자등록번호)
pub fn tidy(mut v: Vec<Want>) -> Vec<Want> {
    if v.iter().any(|w| matches!(w, Want::Mobile | Want::Fax | Want::BizNo)) {
        v.retain(|w| *w != Want::Phone);
    }
    let mut out: Vec<Want> = Vec::new();
    for w in v {
        if !out.contains(&w) {
            out.push(w);
        }
    }
    out.truncate(3);
    out
}

/// 본문에서 뽑은 값 하나
#[derive(Clone, Debug, PartialEq)]
struct Cand {
    kind: CKind,
    value: String,
    start: usize,
    end: usize,
    /// 앞에 '팩스·FAX·F' 가 붙음
    fax: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum CKind {
    Mobile,
    Land,
    Email,
    BizNo,
    Money,
    Date,
    Percent,
    Address,
    Person,
}

/// 찾은 답 — 종류별 값(없을 수 있음), 근거 글(질문에 맞는 곳), 근거 글 안 표시할 곳, 질문 낱말 곁인지, 구절에 모인 낱말 묶음 수
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Found {
    pub items: Vec<(Want, String)>,
    pub context: String,
    pub marks: Vec<(usize, usize)>,
    pub near: bool,
    pub groups: usize,
}

/// 질문 낱말 묶음 — (표기들, 중요도)
pub type Term = (Vec<String>, f32);

/// 값과 질문 낱말이 이만큼(글자) 안에 있으면 '곁'
const NEAR_CHARS: usize = 160;
/// 질문 낱말이 모인 곳을 볼 너비 (글자)
const WINDOW_CHARS: usize = 200;

/// 국내 지역번호 (02, 031~064, 070, 080, 050x)
fn area_ok(a: &str) -> bool {
    matches!(
        a,
        "02" | "031" | "032" | "033" | "041" | "042" | "043" | "044" | "051" | "052" | "053" | "054" | "055" | "061" | "062" | "063" | "064" | "070" | "080"
    ) || (a.len() == 4 && a.starts_with("050"))
}

fn before(text: &str, start: usize, n: usize) -> &str {
    let mut i = start.saturating_sub(n);
    while i > 0 && !text.is_char_boundary(i) {
        i -= 1;
    }
    &text[i..start]
}

/// 숫자 덩어리를 번호로 읽기 (구분: - . 공백 괄호)
fn number_at(text: &str, start: usize) -> Option<(usize, Vec<String>, bool)> {
    let b = text.as_bytes();
    let mut i = start;
    let mut groups: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut plus = false;
    if b[i] == b'+' {
        plus = true;
        i += 1;
    } else if b[i] == b'(' {
        i += 1;
    }
    let mut last_digit_end = start;
    // 구분 글자는 한 가지로만 (053-810-4328 1588-1234 처럼 공백 뒤 다른 번호가 이어 붙지 않게)
    let mut sep: Option<u8> = None;
    let max_groups = if plus { 4 } else { 3 };
    while i < b.len() {
        let c = b[i];
        if c.is_ascii_digit() {
            cur.push(c as char);
            i += 1;
            last_digit_end = i;
            continue;
        }
        // 구분 글자 하나 (괄호 뒤엔 공백·붙임표 하나 더), 그 뒤가 숫자여야 이어짐
        if matches!(c, b'-' | b'.' | b' ' | b')') && !cur.is_empty() && groups.len() + 1 < max_groups && sep.is_none_or(|k| k == c || c == b')') {
            let mut j = i + 1;
            if c == b')' && j < b.len() && matches!(b[j], b' ' | b'-') {
                j += 1;
            }
            if j < b.len() && b[j].is_ascii_digit() {
                if c != b')' {
                    sep = Some(c);
                }
                groups.push(std::mem::take(&mut cur));
                i = j;
                continue;
            }
        }
        break;
    }
    if !cur.is_empty() {
        groups.push(cur);
    }
    if groups.is_empty() {
        return None;
    }
    Some((last_digit_end, groups, plus))
}

fn classify(groups: &[String], plus: bool) -> Option<(CKind, String)> {
    let mut g: Vec<String> = groups.to_vec();
    // +82 10 1234 5678 → 010-1234-5678
    if plus && g.first().is_some_and(|x| x == "82") && g.len() >= 2 {
        g.remove(0);
        let f = g[0].trim_start_matches('0').to_string();
        g[0] = format!("0{f}");
    } else if plus {
        return None;
    }
    let lens: Vec<usize> = g.iter().map(|x| x.len()).collect();
    let all: String = g.concat();
    // 휴대폰: 010-1234-5678 · 01012345678
    let mobile_pre = all.len() >= 3 && matches!(&all[..3], "010" | "011" | "016" | "017" | "018" | "019");
    if mobile_pre && (lens == [3, 4, 4] || lens == [3, 3, 4] || (lens.len() == 1 && (all.len() == 11 || all.len() == 10))) {
        let (a, m, l) = (&all[..3], &all[3..all.len() - 4], &all[all.len() - 4..]);
        return Some((CKind::Mobile, format!("{a}-{m}-{l}")));
    }
    // 사업자등록번호 123-45-67890
    if lens == [3, 2, 5] {
        return Some((CKind::BizNo, g.join("-")));
    }
    // 지역번호 전화 053-810-4328 · (02)123-4567
    if lens.len() == 3 && area_ok(&g[0]) && (3..=4).contains(&lens[1]) && lens[2] == 4 {
        return Some((CKind::Land, g.join("-")));
    }
    // 대표번호 1588-1234
    if lens == [4, 4] && matches!(&g[0][..2], "15" | "16" | "18") {
        return Some((CKind::Land, g.join("-")));
    }
    None
}

/// 본문에서 번호·이메일을 모두 뽑음 (연락처)
fn contact_cands(text: &str) -> Vec<Cand> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        let starts_num = c.is_ascii_digit() || ((c == b'+' || c == b'(') && i + 1 < b.len() && b[i + 1].is_ascii_digit());
        // 앞 글자가 숫자·글자면 다른 덩어리의 일부 ('M.010…' 처럼 글자 뒤 마침표는 머리표)
        let prev_ok = i == 0
            || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'-' || b[i - 1] == b'@' || (b[i - 1] == b'.' && !(i >= 2 && b[i - 2].is_ascii_alphabetic())));
        if starts_num && prev_ok {
            if let Some((end, groups, plus)) = number_at(text, i) {
                // 뒤에 숫자·글자가 바로 붙으면 다른 번호(계좌·주민번호 등)의 일부
                let next_ok = end >= b.len() || !(b[end].is_ascii_alphanumeric() || b[end] == b'@');
                if next_ok {
                    if let Some((kind, value)) = classify(&groups, plus) {
                        let pre = before(text, i, 15).to_lowercase();
                        let pre_t = pre.trim_end_matches([' ', ':', '.', ')', '(', '-']);
                        let fax = pre.contains("팩스") || pre.contains("fax") || pre_t.ends_with('f');
                        out.push(Cand { kind, value, start: i, end, fax });
                    }
                }
                i = end.max(i + 1);
                continue;
            }
        }
        if c == b'@' {
            if let Some(cand) = email_at(text, i) {
                i = cand.end;
                out.push(cand);
                continue;
            }
        }
        i += 1;
    }
    out
}

fn email_at(text: &str, at: usize) -> Option<Cand> {
    let b = text.as_bytes();
    let local = |c: u8| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'%' | b'+' | b'-');
    let dom = |c: u8| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-');
    let mut s = at;
    while s > 0 && local(b[s - 1]) {
        s -= 1;
    }
    let mut e = at + 1;
    while e < b.len() && dom(b[e]) {
        e += 1;
    }
    // 끝의 마침표는 문장 부호
    while e > at + 1 && b[e - 1] == b'.' {
        e -= 1;
    }
    if s == at || e <= at + 1 {
        return None;
    }
    let domain = &text[at + 1..e];
    let tld = domain.rsplit('.').next().unwrap_or("");
    if !domain.contains('.') || tld.len() < 2 || !tld.bytes().all(|c| c.is_ascii_alphabetic()) {
        return None;
    }
    Some(Cand { kind: CKind::Email, value: text[s..e].to_string(), start: s, end: e, fax: false })
}


fn hangul(c: char) -> bool {
    ('가'..='힣').contains(&c)
}

/// 글자 경계로 내림
fn floor_b(text: &str, mut i: usize) -> usize {
    i = i.min(text.len());
    while i > 0 && !text.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// 숫자 하나 읽기 (쉼표·소수점) → 끝
fn read_number(b: &[u8], mut i: usize) -> usize {
    let mut last = i;
    while i < b.len() {
        if b[i].is_ascii_digit() {
            i += 1;
            last = i;
        } else if (b[i] == b',' || b[i] == b'.') && i + 1 < b.len() && b[i + 1].is_ascii_digit() {
            i += 1;
        } else {
            break;
        }
    }
    last
}

fn skip_sp(b: &[u8], mut i: usize) -> usize {
    while i < b.len() && b[i] == b' ' {
        i += 1;
    }
    i
}

/// 금액: 5,000만 원 · 5억 3,000만원 · 1.2억 · 3,000,000원 · $1,200 · 1,000 달러
fn money_cands(text: &str) -> Vec<Cand> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    const MAG: [&str; 7] = ["천만", "백만", "십만", "조", "억", "만", "천"];
    const CUR: [&str; 7] = ["원", "달러", "불", "usd", "엔", "유로", "위안"];
    while i < b.len() {
        let prev_ok = i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'.' || b[i - 1] == b',' || b[i - 1] == b'-');
        if !(b[i].is_ascii_digit() && prev_ok) {
            i += 1;
            continue;
        }
        let start = i;
        let mut j = read_number(b, i);
        let mut has_mag = false;
        let mut strong_mag = false;
        let mut has_cur = false;
        // 숫자+단위가 이어지는 동안 (5억 3,000만)
        loop {
            let k = skip_sp(b, j);
            let rest = &text[floor_b(text, k)..];
            if let Some(m) = MAG.iter().find(|m| rest.starts_with(**m)) {
                has_mag = true;
                strong_mag |= *m != "천";
                j = k + m.len();
                let k2 = skip_sp(b, j);
                if k2 < b.len() && b[k2].is_ascii_digit() {
                    j = read_number(b, k2);
                    continue;
                }
            }
            break;
        }
        let k = skip_sp(b, j);
        let rest = text[floor_b(text, k)..].to_lowercase();
        if let Some(c) = CUR.iter().find(|c| rest.starts_with(**c)) {
            has_cur = true;
            j = k + c.len();
        }
        let before = text[..start].trim_end().to_lowercase();
        let dollar = before.ends_with('$') || before.ends_with("usd") || before.ends_with("금");
        // '제3조'·'제2억'처럼 차례를 뜻하는 '제' 뒤 숫자는 금액이 아님
        if text[..start].ends_with('제') {
            i = j.max(i + 1);
            while i < b.len() && !text.is_char_boundary(i) {
                i += 1;
            }
            continue;
        }
        // 단위 뒤에 사람·물건 세는 말이 오면 금액이 아님 (3만 명)
        let k = skip_sp(b, j);
        let counter = text[floor_b(text, k)..].chars().next().is_some_and(|c| "명개건회평장부권곳대석배년월일".contains(c));
        let ok = (has_cur || (strong_mag && !counter) || (dollar && j > start)) && !(has_mag && !has_cur && counter);
        if ok {
            let s0 = if before.ends_with('$') { text[..start].trim_end().len() - 1 } else { start };
            out.push(Cand { kind: CKind::Money, value: text[s0..j].trim().to_string(), start: s0, end: j, fax: false });
        }
        i = j.max(i + 1);
        while i < b.len() && !text.is_char_boundary(i) {
            i += 1;
        }
    }
    out
}

/// 비율: 30% · 12.5 % · 30퍼센트 · 5%p
fn percent_cands(text: &str) -> Vec<Cand> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let prev_ok = i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'.');
        if !(b[i].is_ascii_digit() && prev_ok) {
            i += 1;
            continue;
        }
        let start = i;
        let j = read_number(b, i);
        let k = skip_sp(b, j);
        let rest = &text[floor_b(text, k)..];
        let unit = ["%p", "%", "％", "퍼센트", "프로"].iter().find(|u| rest.starts_with(**u)).map(|u| u.len());
        if let Some(u) = unit {
            out.push(Cand { kind: CKind::Percent, value: text[start..k + u].to_string(), start, end: k + u, fax: false });
            i = k + u;
        } else {
            i = j.max(i + 1);
        }
        while i < b.len() && !text.is_char_boundary(i) {
            i += 1;
        }
    }
    out
}

/// 날짜 하나: 2026.3.15 · 2026-03-15 · 2026. 3. 15. · 2026년 3월 15일 · 2026년 3월 · 2026.3 · 3월 15일 → 끝
fn date_at(text: &str, i: usize) -> Option<usize> {
    let b = text.as_bytes();
    let num = |p: usize| -> Option<(u32, usize)> {
        let mut e = p;
        while e < b.len() && b[e].is_ascii_digit() && e - p < 4 {
            e += 1;
        }
        if e == p || (e < b.len() && b[e].is_ascii_digit()) {
            return None;
        }
        text[p..e].parse::<u32>().ok().map(|v| (v, e))
    };
    let (a, e1) = num(i)?;
    let rest = |p: usize| &text[floor_b(text, p)..];
    // 2026년 3월 15일
    if (1990..=2099).contains(&a) && rest(e1).starts_with('년') {
        let p = skip_sp(b, e1 + '년'.len_utf8());
        let (m, e2) = num(p)?;
        if !(1..=12).contains(&m) || !rest(e2).starts_with('월') {
            return Some(e1 + '년'.len_utf8());
        }
        let after_m = e2 + '월'.len_utf8();
        let p = skip_sp(b, after_m);
        if let Some((d, e3)) = num(p) {
            if (1..=31).contains(&d) && rest(e3).starts_with('일') {
                return Some(e3 + '일'.len_utf8());
            }
        }
        return Some(after_m);
    }
    // 3월 15일
    if (1..=12).contains(&a) && rest(e1).starts_with('월') {
        let p = skip_sp(b, e1 + '월'.len_utf8());
        let (d, e3) = num(p)?;
        if (1..=31).contains(&d) && rest(e3).starts_with('일') {
            return Some(e3 + '일'.len_utf8());
        }
        return None;
    }
    // 2026.3.15 · 2026-03-15 · 2026/3/15 · 2026. 3. 15. · 2026.3
    if (1990..=2099).contains(&a) && e1 < b.len() && matches!(b[e1], b'.' | b'-' | b'/') {
        let sep = b[e1];
        let (m, e2) = num(skip_sp(b, e1 + 1))?;
        if !(1..=12).contains(&m) {
            return None;
        }
        if e2 < b.len() && b[e2] == sep {
            if let Some((d, e3)) = num(skip_sp(b, e2 + 1)) {
                if (1..=31).contains(&d) {
                    return Some(if e3 < b.len() && b[e3] == b'.' && sep == b'.' { e3 + 1 } else { e3 });
                }
            }
        }
        // 해·달만 (뒤에 숫자가 바로 붙으면 다른 수)
        if e2 >= b.len() || !(b[e2] == sep && e2 + 1 < b.len() && b[e2 + 1].is_ascii_digit()) {
            return Some(e2);
        }
    }
    None
}

/// 날짜·기간: 날짜 하나 또는 '날짜 ~ 날짜'
fn date_cands(text: &str) -> Vec<Cand> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let prev_ok = i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'.' || b[i - 1] == b'-' || b[i - 1] == b'/');
        if b[i].is_ascii_digit() && prev_ok {
            if let Some(mut e) = date_at(text, i) {
                // 기간: ~ · ∼ · – · - 뒤 날짜
                let k = skip_sp(b, e);
                let rest = &text[floor_b(text, k)..];
                if let Some(sep) = ["~", "∼", "～", "–", "-"].iter().find(|s| rest.starts_with(**s)) {
                    let k2 = skip_sp(b, k + sep.len());
                    if k2 < b.len() && b[k2].is_ascii_digit() {
                        if let Some(e2) = date_at(text, k2) {
                            e = e2;
                        }
                    }
                }
                out.push(Cand { kind: CKind::Date, value: text[i..e].trim().to_string(), start: i, end: e, fax: false });
                i = e;
                while i < b.len() && !text.is_char_boundary(i) {
                    i += 1;
                }
                continue;
            }
            // 날짜가 아닌 숫자 덩어리는 통째로 건너뜀
            let mut e = i;
            while e < b.len() && (b[e].is_ascii_digit() || matches!(b[e], b'.' | b'-' | b'/' | b',')) {
                e += 1;
            }
            i = e.max(i + 1);
            continue;
        }
        i += 1;
    }
    out
}

/// 주소: '…시·도·군·구 … …로·길 123(-4)' (도로명 주소)
fn address_cands(text: &str) -> Vec<Cand> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if !b[i].is_ascii_digit() || (i > 0 && b[i - 1].is_ascii_digit()) {
            i += 1;
            continue;
        }
        // 숫자 앞 낱말이 '…로'·'…길'
        let head = text[..i].trim_end();
        let road = head.ends_with('로') || head.ends_with('길');
        let mut e = i;
        while e < b.len() && b[e].is_ascii_digit() {
            e += 1;
        }
        if road {
            if e + 1 < b.len() && b[e] == b'-' && b[e + 1].is_ascii_digit() {
                e += 1;
                while e < b.len() && b[e].is_ascii_digit() {
                    e += 1;
                }
            }
            // 앞쪽 낱말 다섯 개 안에서 '시·도·군·구'로 끝나는 첫 낱말부터
            let toks: Vec<(usize, &str)> = head.split(' ').scan(0usize, |p, t| {
                let s = *p;
                *p += t.len() + 1;
                Some((s, t))
            }).collect();
            let n = toks.len();
            let mut start = None;
            for &(s, t) in toks.iter().skip(n.saturating_sub(6)) {
                let t = t.trim_start_matches(['(', ',', ':']);
                if t.chars().count() >= 2 && (t.ends_with('시') || t.ends_with('도') || t.ends_with('군') || t.ends_with('구')) && t.chars().all(hangul) {
                    start = Some(s + (head[s..].len() - head[s..].trim_start_matches(['(', ',', ':']).len()));
                    break;
                }
            }
            if let Some(s) = start {
                out.push(Cand { kind: CKind::Address, value: text[s..e].to_string(), start: s, end: e, fax: false });
            }
        }
        i = e.max(i + 1);
    }
    out
}

/// 흔한 성씨 (사람 이름 가려내기)
const SURNAMES: &str = "김이박최정강조윤장임한오서신권황안송류유전홍고문양손배백허남심노하곽성차주우구민진나지엄채원천방공현함변염여추도소석선설마길연위표명기반왕금옥육인맹제모탁국은편용예경봉사부가복태목형계피두감음빈동온호범좌팽승간상시갈단견당";
const SURNAMES2: [&str; 7] = ["남궁", "황보", "제갈", "선우", "독고", "사공", "서문"];
/// 사람 이름처럼 보이지만 아닌 말
const NOT_NAMES: &[&str] = &[
    "대표", "대표이사", "대표자", "이사", "이사회", "이사장", "사장", "사업", "사업자", "사업비", "기술", "기술료", "기관", "기업", "회사", "주식", "주식회사",
    "담당", "담당자", "책임", "책임자", "교수", "연구", "연구원", "정부", "지원", "계획", "결과", "보고", "승인", "요청", "검토", "진행", "관련", "신청",
    "성명", "이름", "직위", "직급", "소속", "부서", "연락처", "전화", "주소", "성함", "임원", "감사", "위원", "위원장", "부장", "차장", "과장", "대리",
    "사원", "팀장", "원장", "단장", "센터장", "실장", "본부장", "학과", "학부", "대학", "대학교", "홍보", "경영", "운영", "시행", "공고", "안내", "문의",
    "확인", "작성", "제출", "대상", "내용", "기간", "금액", "일시", "장소", "정도", "이상", "이하", "전체", "일부", "기타", "비고", "합계", "소계", "해당",
    "이번", "지난", "다음", "주요", "주관", "공동", "공공", "한국", "대한", "정보", "구분", "현황", "명단", "목록", "참석", "참석자", "작성자", "보고자",
    "신청인", "신청자", "강사", "고객", "고문", "기타", "부문", "부분", "부록", "사항", "사유", "서명", "서식", "성과", "소개", "수행", "시간", "시작",
    "연도", "예정", "우수", "유의", "의견", "인력", "인원", "일반", "임시", "장관", "전문", "조건", "주제", "지역", "지정", "진단", "최종", "추진",
];

fn name_ok(t: &str) -> bool {
    let n = t.chars().count();
    if !(2..=4).contains(&n) || !t.chars().all(hangul) || NOT_NAMES.contains(&t) {
        return false;
    }
    SURNAMES2.iter().any(|s| t.starts_with(s)) || t.chars().next().is_some_and(|c| SURNAMES.contains(c))
}

/// 이름 뒤 조사를 뗌 (홍길동이 → 홍길동)
fn strip_josa(t: &str) -> &str {
    for j in ["께서", "에게", "님", "씨", "이", "가", "은", "는", "을", "를", "의", "과", "와"] {
        if let Some(r) = t.strip_suffix(j) {
            if r.chars().count() >= 2 && (j.chars().count() > 1 || t.chars().count() >= 4 || matches!(j, "님" | "씨")) {
                return r;
            }
        }
    }
    t
}

/// 사람: 직함·자리 낱말 바로 뒤(대표 홍길동 · 담당자: 이창용) 또는 바로 앞(홍길동 대표)의 이름
fn person_cands(text: &str) -> Vec<Cand> {
    const ROLES: &[&str] = &[
        "대표이사", "대표자", "대표", "담당자", "책임자", "연구책임자", "성명", "작성자", "보고자", "신청인", "신청자", "교수", "팀장", "원장", "센터장", "단장",
        "소장", "회장", "사장", "이사장", "실장", "본부장", "위원장", "학과장", "총장", "부총장", "처장", "감사",
    ];
    let mut out: Vec<Cand> = Vec::new();
    let runs: Vec<(usize, usize)> = {
        // 한글 덩어리들
        let mut v = Vec::new();
        let mut s: Option<usize> = None;
        for (p, c) in text.char_indices() {
            if hangul(c) {
                if s.is_none() {
                    s = Some(p);
                }
            } else if let Some(a) = s.take() {
                v.push((a, p));
            }
        }
        if let Some(a) = s {
            v.push((a, text.len()));
        }
        v
    };
    for (k, &(a, e)) in runs.iter().enumerate() {
        let tok = &text[a..e];
        if !ROLES.contains(&tok) {
            continue;
        }
        // 뒤: 띄어쓰기·쌍점·괄호 따위만 사이에 (12바이트 안)
        if let Some(&(na, ne)) = runs.get(k + 1) {
            let gap = &text[e..na];
            if gap.len() <= 12 && gap.chars().all(|c| matches!(c, ' ' | ':' | '：' | '|' | '·' | ')' | '(' | '-' | '\t')) {
                let t = strip_josa(&text[na..ne]);
                if name_ok(t) {
                    out.push(Cand { kind: CKind::Person, value: t.to_string(), start: na, end: na + t.len(), fax: false });
                    continue;
                }
            }
        }
        // 앞: '홍길동 대표'
        if k > 0 {
            let (pa, pe) = runs[k - 1];
            if &text[pe..a] == " " {
                let t = &text[pa..pe];
                if name_ok(t) {
                    out.push(Cand { kind: CKind::Person, value: t.to_string(), start: pa, end: pe, fax: false });
                }
            }
        }
    }
    out.sort_by_key(|c| c.start);
    out.dedup_by(|a, b| a.start == b.start);
    out
}

fn fits(want: Want, c: &Cand) -> bool {
    match want {
        Want::Mobile => c.kind == CKind::Mobile,
        Want::Phone => matches!(c.kind, CKind::Mobile | CKind::Land) && !c.fax,
        Want::Fax => c.kind == CKind::Land && c.fax,
        Want::Email => c.kind == CKind::Email,
        Want::BizNo => c.kind == CKind::BizNo,
        Want::Money => c.kind == CKind::Money,
        Want::Date => c.kind == CKind::Date,
        Want::Percent => c.kind == CKind::Percent,
        Want::Address => c.kind == CKind::Address,
        Want::Person => c.kind == CKind::Person,
    }
}

/// 찾는 종류에 필요한 값만 뽑음
fn cands_for(text: &str, wants: &[Want]) -> Vec<Cand> {
    let mut out = Vec::new();
    if wants.iter().any(|w| matches!(w, Want::Mobile | Want::Phone | Want::Email | Want::Fax | Want::BizNo)) {
        out.extend(contact_cands(text));
    }
    if wants.contains(&Want::Money) {
        out.extend(money_cands(text));
    }
    if wants.contains(&Want::Date) {
        out.extend(date_cands(text));
    }
    if wants.contains(&Want::Percent) {
        out.extend(percent_cands(text));
    }
    if wants.contains(&Want::Address) {
        out.extend(address_cands(text));
    }
    if wants.contains(&Want::Person) {
        out.extend(person_cands(text));
    }
    out
}

/// 바이트 자리들 → 글자 자리들 (자리는 오름차순)
fn char_pos(text: &str, sorted: &[usize]) -> Vec<usize> {
    let mut out = Vec::with_capacity(sorted.len());
    let (mut pb, mut pc) = (0usize, 0usize);
    for &p in sorted {
        let p = floor_b(text, p);
        if p >= pb {
            pc += text[pb..p].chars().count();
            pb = p;
        } else {
            pc = text[..p].chars().count();
            pb = p;
        }
        out.push(pc);
    }
    out
}

/// 질문 낱말이 나온 곳 (시작, 끝, 묶음 번호) — 영문은 대소문자 무시
fn term_hits(text: &str, terms: &[Term]) -> Vec<(usize, usize, usize)> {
    let low = text.to_ascii_lowercase();
    let mut out = Vec::new();
    for (g, (forms, _)) in terms.iter().enumerate() {
        for f in forms {
            let f = f.trim().to_ascii_lowercase();
            if f.is_empty() {
                continue;
            }
            for (p, _) in low.match_indices(f.as_str()).take(400) {
                out.push((p, p + f.len(), g));
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

/// 질문 낱말이 모인 곳 — 중심 낱말(사람·회사 이름처럼 가장 무거운 낱말) 한 곳과 그 둘레
struct Spot {
    /// 중심 낱말 자리 (바이트·글자) — 값과의 거리는 여기서 잼
    b0: usize,
    b1: usize,
    c0: usize,
    c1: usize,
    /// 둘레(앞뒤 반 너비 안) 낱말들이 걸친 곳 (바이트) — 근거 글
    nb0: usize,
    nb1: usize,
    /// 둘레의 중심 낱말 묶음 수, 무게 합, 묶음 수
    core: usize,
    score: f32,
    groups: usize,
}

/// 중심 낱말이 나온 곳마다 둘레를 셈 — 중심 낱말 묶음을 가장 많이 품은 곳들만
fn spots(text: &str, terms: &[Term], hits: &[(usize, usize, usize)]) -> Vec<Spot> {
    if hits.is_empty() {
        return Vec::new();
    }
    let present: Vec<bool> = (0..terms.len()).map(|g| hits.iter().any(|h| h.2 == g)).collect();
    let core_w = terms.iter().enumerate().filter(|(g, _)| present[*g]).map(|(_, t)| t.1).fold(0.0f32, f32::max);
    let is_core = |g: usize| (terms[g].1 - core_w).abs() < 1e-3;
    let starts: Vec<usize> = hits.iter().map(|h| h.0).collect();
    let cs = char_pos(text, &starts);
    let ce: Vec<usize> = hits.iter().zip(&cs).map(|(h, c)| c + text[h.0..h.1].chars().count()).collect();
    let half = WINDOW_CHARS / 2;
    let mut freq = vec![0usize; terms.len()];
    for h in hits {
        freq[h.2] += 1;
    }
    let mut out = Vec::new();
    let mut seen = vec![0u32; terms.len()];
    let mut lo = 0usize;
    for i in 0..hits.len() {
        if !is_core(hits[i].2) {
            continue;
        }
        while lo < i && cs[lo] + half < cs[i] {
            lo += 1;
        }
        seen.iter_mut().for_each(|x| *x = 0);
        let (mut nb0, mut nb1) = (hits[i].0, hits[i].1);
        let mut j = lo;
        while j < hits.len() && cs[j] <= ce[i] + half {
            if ce[j] + half >= cs[i] {
                seen[hits[j].2] += 1;
                nb0 = nb0.min(hits[j].0);
                nb1 = nb1.max(hits[j].1);
            }
            j += 1;
        }
        let groups = seen.iter().filter(|x| **x > 0).count();
        let core = seen.iter().enumerate().filter(|(g, x)| **x > 0 && is_core(*g)).count();
        // 무게 합 — 문서에 드물게 나오는 낱말일수록 조금 더 (같은 수의 낱말이 모인 곳이면 드문 말이 있는 곳이 답에 가까움)
        let score: f32 = seen.iter().enumerate().filter(|(_, x)| **x > 0).map(|(g, _)| terms[g].1 * (1.0 + 1.0 / freq[g].max(1) as f32)).sum();
        out.push(Spot { b0: hits[i].0, b1: hits[i].1, c0: cs[i], c1: ce[i], nb0, nb1, core, score, groups });
    }
    let max_core = out.iter().map(|s| s.core).max().unwrap_or(0);
    out.retain(|s| s.core == max_core);
    out
}

/// 답 찾기 — 질문 낱말이 모인 곳(구절)과, 찾는 종류면 그 곁의 값
/// 찾는 종류가 없으면 구절만 (낱말 묶음이 둘 이상 모인 곳이 있을 때)
pub fn find(text: &str, terms: &[Term], wants: &[Want]) -> Option<Found> {
    if text.is_empty() {
        return None;
    }
    let hits = term_hits(text, terms);
    let spots = spots(text, terms, &hits);
    let best = spots.iter().max_by(|a, b| a.score.partial_cmp(&b.score).unwrap_or(std::cmp::Ordering::Equal).then(b.b0.cmp(&a.b0)));
    let mut items: Vec<(Want, String)> = Vec::new();
    let mut picked: Vec<Cand> = Vec::new();
    let mut anchor: Option<(usize, usize)> = None;
    let mut near_all = true;
    if !wants.is_empty() {
        let mut cands = cands_for(text, wants);
        cands.sort_by_key(|c| c.start);
        let cpos = char_pos(text, &cands.iter().map(|c| c.start).collect::<Vec<_>>());
        let cend: Vec<usize> = cands.iter().zip(&cpos).map(|(c, p)| p + text[c.start..c.end].chars().count()).collect();
        for &want in wants {
            // (순위, 글자 거리, 후보 번호, 모인 곳 번호)
            let mut pick: Option<(usize, usize, usize, Option<usize>)> = None;
            for (ci, c) in cands.iter().enumerate() {
                if !fits(want, c) {
                    continue;
                }
                let (rank, d, si) = if spots.is_empty() {
                    (cpos[ci], usize::MAX, None)
                } else {
                    // 모인 곳 뒤쪽은 거리 그대로, 앞쪽은 '곁' 거리만큼 물림 (표에서 값은 이름 뒤에 옴)
                    // 둘레에 다른 질문 낱말(기술료·결성일 …)이 많은 곳일수록 조금 더 가깝게 봄
                    let top = spots.iter().map(|s| s.score).fold(0.0f32, f32::max);
                    let mut r = (usize::MAX, usize::MAX, None);
                    for (k, s) in spots.iter().enumerate() {
                        let (rk, d) = if cpos[ci] >= s.c1 {
                            (cpos[ci] - s.c1, cpos[ci] - s.c1)
                        } else if cend[ci] <= s.c0 {
                            let d = s.c0 - cend[ci];
                            (d * 2 + NEAR_CHARS, d)
                        } else {
                            (0, 0)
                        };
                        let rk = rk + ((top - s.score).max(0.0) * 20.0) as usize;
                        if rk < r.0 {
                            r = (rk, d, Some(k));
                        }
                    }
                    r
                };
                if pick.as_ref().is_none_or(|p| rank < p.0) {
                    pick = Some((rank, d, ci, si));
                }
            }
            if let Some((_, d, ci, si)) = pick {
                near_all &= d <= NEAR_CHARS;
                items.push((want, cands[ci].value.clone()));
                picked.push(cands[ci].clone());
                if anchor.is_none() {
                    anchor = si.map(|k| (spots[k].b0, spots[k].b1));
                }
            }
        }
    }
    if items.is_empty() {
        near_all = false;
    }
    // 근거 글: 고른 값과 그 곁 모인 곳, 값이 없으면 가장 잘 모인 곳
    let (lo, hi) = if !picked.is_empty() {
        let mut lo = picked.iter().map(|c| c.start).min().unwrap_or(0);
        let mut hi = picked.iter().map(|c| c.end).max().unwrap_or(0);
        if let Some((a, e)) = anchor {
            if text[a.min(lo)..e.max(hi)].chars().count() <= NEAR_CHARS * 2 {
                lo = lo.min(a);
                hi = hi.max(e);
            }
        }
        (lo, hi)
    } else {
        // 종류 없는 질문: 낱말 묶음 둘 이상이 모인 곳만 (하나뿐이면 '찾은 곳' 목록과 같음)
        let b = best?;
        if b.groups < 2 {
            return None;
        }
        (b.nb0, b.nb1)
    };
    let pad = if picked.is_empty() { 40 } else { 24 };
    let (mut s, mut e) = widen(text, lo, hi, pad);
    // 낱말 가운데서 자르지 않게 (넓힌 가장자리의 첫 공백 뒤 · 마지막 공백 앞)
    if s > 0 {
        if let Some(k) = text[s..lo].find(' ') {
            s += k + 1;
        }
    }
    if e < text.len() {
        if let Some(k) = text[hi..e].rfind(' ') {
            e = hi + k;
        }
    }
    let context: String = text[s..e].to_string();
    let mut marks: Vec<(usize, usize)> = picked.iter().filter(|c| c.start >= s && c.end <= e).map(|c| (c.start - s, c.end - s)).collect();
    for h in hits.iter().filter(|h| h.0 >= s && h.1 <= e) {
        marks.push((h.0 - s, h.1 - s));
    }
    marks.sort();
    // 겹친 곳 합침
    let mut merged: Vec<(usize, usize)> = Vec::new();
    for m in marks {
        match merged.last_mut() {
            Some(l) if m.0 <= l.1 => l.1 = l.1.max(m.1),
            _ => merged.push(m),
        }
    }
    let groups = best.map(|b| b.groups).unwrap_or(0);
    Some(Found { items, context, marks: merged, near: near_all, groups })
}

/// [lo, hi) 를 앞뒤로 n 글자씩 넓힘 (글자 경계)
fn widen(text: &str, lo: usize, hi: usize, n: usize) -> (usize, usize) {
    let mut s = lo;
    for _ in 0..n {
        if s == 0 {
            break;
        }
        s -= 1;
        while s > 0 && !text.is_char_boundary(s) {
            s -= 1;
        }
    }
    let mut e = hi;
    for _ in 0..n {
        if e >= text.len() {
            break;
        }
        e += 1;
        while e < text.len() && !text.is_char_boundary(e) {
            e += 1;
        }
    }
    (s, e.min(text.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 낱말 하나씩 중요도 3
    fn subj(s: &[&str]) -> Vec<Term> {
        vec![(s.iter().map(|x| x.to_string()).collect(), 3.0)]
    }

    fn terms(t: &[(&[&str], f32)]) -> Vec<Term> {
        t.iter().map(|(f, w)| (f.iter().map(|x| x.to_string()).collect(), *w)).collect()
    }

    #[test]
    fn wants_from_words() {
        assert_eq!(want_of("핸드폰"), Some(Want::Mobile));
        assert_eq!(want_of("H.P"), Some(Want::Mobile));
        assert_eq!(want_of("전화번호"), Some(Want::Phone));
        assert_eq!(want_of("이메일"), Some(Want::Email));
        assert_eq!(want_of("사업자등록번호"), Some(Want::BizNo));
        assert_eq!(want_of("겸직"), None);
        // 묻는 말은 어미가 붙어도, 문서에 적힐 말은 '부드럽게'
        assert_eq!(intent_of("얼마였지"), Some((Want::Money, Role::Drop)));
        assert_eq!(intent_of("언제야"), Some((Want::Date, Role::Drop)));
        assert_eq!(intent_of("누구지"), Some((Want::Person, Role::Drop)));
        assert_eq!(intent_of("사업비"), Some((Want::Money, Role::Soft)));
        assert_eq!(intent_of("결성일"), Some((Want::Date, Role::Soft)));
        assert_eq!(intent_of("지분율"), Some((Want::Percent, Role::Soft)));
        assert_eq!(intent_of("소재지"), Some((Want::Address, Role::Soft)));
        assert_eq!(tidy(vec![Want::Mobile, Want::Phone, Want::Mobile]), vec![Want::Mobile]);
        assert_eq!(tidy(vec![Want::Phone, Want::Email]), vec![Want::Phone, Want::Email]);
        assert_eq!(tidy(vec![Want::Fax, Want::Phone]), vec![Want::Fax]);
    }

    #[test]
    fn numbers() {
        let t = "대표 053-810-4328 팩스 053-810-4329 휴대 010.1234.5678 또는 01098765432, (02)123-4567 1588-1234 사업자 123-45-67890";
        let c = contact_cands(t);
        let v: Vec<(&str, CKind, bool)> = c.iter().map(|c| (c.value.as_str(), c.kind, c.fax)).collect();
        assert_eq!(
            v,
            vec![
                ("053-810-4328", CKind::Land, false),
                ("053-810-4329", CKind::Land, true),
                ("010-1234-5678", CKind::Mobile, false),
                ("010-9876-5432", CKind::Mobile, false),
                ("02-123-4567", CKind::Land, false),
                ("1588-1234", CKind::Land, false),
                ("123-45-67890", CKind::BizNo, false),
            ]
        );
        // 날짜·계좌·주민번호 모양·긴 숫자는 번호가 아님
        assert!(contact_cands("2026-12-30 회의, 계좌 110-123-456789, 900101-1234567, 주문 0101234567890").is_empty());
        // +82
        assert_eq!(contact_cands("Mobile +82-10-2222-3333")[0].value, "010-2222-3333");
        // 머리표가 붙어 있어도 (H.P.010-…, T.053-…)
        let h = contact_cands("H.P.010-7777-8888 T.053-111-2222 1.5배");
        assert_eq!(h.iter().map(|c| c.value.as_str()).collect::<Vec<_>>(), vec!["010-7777-8888", "053-111-2222"]);
        // 이메일
        let e = contact_cands("메일: cdragon@yu.ac.kr. 다른 주소 x@y");
        assert_eq!(e.len(), 1);
        assert_eq!(e[0].value, "cdragon@yu.ac.kr");
    }

    #[test]
    fn picks_number_next_to_name() {
        // 연락처 표 (행이 이어 붙은 글)
        let t = "비상연락망 성명 직위 휴대폰 이메일 김선미 과장 010-1111-2222 ksm@yu.ac.kr 이창용 차장 010-1234-5678 cdragon@yu.ac.kr 박현지 대리 010-3333-4444 phj@yu.ac.kr";
        let f = find(t, &subj(&["이창용"]), &[Want::Mobile]).unwrap();
        assert_eq!(f.items, vec![(Want::Mobile, "010-1234-5678".to_string())]);
        assert!(f.near);
        assert!(f.context.contains("이창용") && f.context.contains("010-1234-5678"));
        // 근거 글은 낱말 가운데서 시작·끝나지 않음
        assert!(!f.context.starts_with('-') && !f.context.starts_with(|c: char| c.is_ascii_digit()), "{}", f.context);
        // 표시할 곳이 근거 글 안 실제 글자를 가리킴
        for (a, b) in &f.marks {
            assert!(f.context.get(*a..*b).is_some());
        }
        let f = find(t, &subj(&["이창용"]), &[Want::Email]).unwrap();
        assert_eq!(f.items[0].1, "cdragon@yu.ac.kr");
        // 전화번호를 물으면 휴대폰도 답 (사무실 번호가 더 가까우면 그것)
        let t2 = "담당자 이창용 (T. 053-810-4328, F. 053-810-4329, M. 010-1234-5678)";
        let f = find(t2, &subj(&["이창용"]), &[Want::Phone]).unwrap();
        assert_eq!(f.items[0].1, "053-810-4328");
        let f = find(t2, &subj(&["이창용"]), &[Want::Fax]).unwrap();
        assert_eq!(f.items[0].1, "053-810-4329");
        let f = find(t2, &subj(&["이창용"]), &[Want::Mobile]).unwrap();
        assert_eq!(f.items[0].1, "010-1234-5678");
        // 이름에서 멀면 '곁'이 아님
        let far = format!("이창용 {} 문의 010-5555-6666", "가".repeat(400));
        let f = find(&far, &subj(&["이창용"]), &[Want::Mobile]).unwrap();
        assert!(!f.near);
        // 번호가 없으면 없음
        let f = find("이창용 차장 회의록", &subj(&["이창용"]), &[Want::Mobile]);
        assert!(f.is_none_or(|f| f.items.is_empty()));
        // 회사 사업자등록번호 (영문 대소문자 무시)
        let t3 = "상호: YU네트웍스 대표: 홍길동 사업자등록번호: 504-81-12345 주소: 경산시";
        let f = find(t3, &subj(&["yu네트웍스"]), &[Want::BizNo]).unwrap();
        assert_eq!(f.items[0].1, "504-81-12345");
        assert!(f.near);
    }

    #[test]
    fn money_dates_percent_address_person() {
        let v = |c: Vec<Cand>| c.into_iter().map(|c| c.value).collect::<Vec<_>>();
        assert_eq!(
            v(money_cands("투자금 5억 원, 기술료 3,000만원(정액) 및 경상 1.5억, 총 50,000,000원. 참가자 3만 명, $1,200 또는 1,000 달러, 2026년 예산")),
            vec!["5억 원", "3,000만원", "1.5억", "50,000,000원", "$1,200", "1,000 달러"]
        );
        assert_eq!(v(money_cands("5억 3,000만 원을 출자")), vec!["5억 3,000만 원"]);
        assert_eq!(v(money_cands("제3조(기술료) 정액기술료 3,000만 원")), vec!["3,000만 원"]);
        assert_eq!(v(percent_cands("지분율 30%, 수익률 12.5 %, 5%p 상승, 20퍼센트")), vec!["30%", "12.5 %", "5%p", "20퍼센트"]);
        assert_eq!(
            v(date_cands("결성일 2026.3.15, 기간 2026. 1. 1. ~ 2026. 12. 31., 계약 2025년 9월 30일, 3월 5일 회의, 2026-03 보고, 전화 053-810-4328, 버전 1.2.3")),
            vec!["2026.3.15", "2026. 1. 1. ~ 2026. 12. 31.", "2025년 9월 30일", "3월 5일", "2026-03"]
        );
        assert_eq!(v(address_cands("본점: 경상북도 경산시 대학로 280 (대동), 지점 대구광역시 북구 호암로 51-3")), vec!["경상북도 경산시 대학로 280", "대구광역시 북구 호암로 51-3"]);
        assert_eq!(v(person_cands("대표이사: 홍길동, 담당자 이창용 차장, 김선미 팀장 참석, 대표 기술 개발")), vec!["홍길동", "이창용", "김선미"]);
    }

    #[test]
    fn answers_by_kind() {
        // 금액: 질문 낱말(회사 + 기술료)이 모인 곳 곁의 금액 — 다른 회사 금액이 아님
        let t = "기술이전 현황. 한빛테크 기술료 1,000만원 (2025). 고결 주식회사 기술이전 계약 체결, 기술료 정액 3,000만 원과 경상 2%. 솔트에버 기술료 500만원.";
        let f = find(t, &terms(&[(&["고결"], 3.0), (&["기술료"], 2.0)]), &[Want::Money]).unwrap();
        assert_eq!(f.items, vec![(Want::Money, "3,000만 원".to_string())]);
        assert!(f.near && f.context.contains("고결"));
        // 날짜
        let t = "2호 조합 결성 총회 개최. 결성일 2025.12.20, 존속기간 8년. 1호 조합 결성일 2021.6.1";
        let f = find(t, &terms(&[(&["2호 조합", "2호조합"], 3.0), (&["결성일"], 2.0)]), &[Want::Date]).unwrap();
        assert_eq!(f.items[0].1, "2025.12.20");
        // 비율
        let t = "주주 현황: 홍길동 60%, 영남대학교기술지주 지분율 15%, 엔젤 25%";
        let f = find(t, &terms(&[(&["영남대학교기술지주", "기술지주"], 3.0), (&["지분율", "지분"], 2.0)]), &[Want::Percent]).unwrap();
        assert_eq!(f.items[0].1, "15%");
        // 사람
        let t = "회사 개요 — 상호 솔트에버, 대표이사 박소금, 설립 2024.5.1";
        let f = find(t, &terms(&[(&["솔트에버"], 3.0), (&["대표이사", "대표"], 1.0)]), &[Want::Person]).unwrap();
        assert_eq!(f.items[0].1, "박소금");
        // 종류 없는 질문: 낱말 둘 이상이 모인 구절
        let t = format!("{} 고결 기술이전 계약의 기간은 계약일로부터 5년으로 한다. {}", "무관한 글 ".repeat(30), "다른 글 ".repeat(30));
        let f = find(&t, &terms(&[(&["고결"], 3.0), (&["계약", "계약기간"], 2.0), (&["기간"], 2.0)]), &[]).unwrap();
        assert!(f.items.is_empty() && f.groups >= 2);
        assert!(f.context.contains("고결 기술이전 계약의 기간은"), "{}", f.context);
        for (a, b) in &f.marks {
            assert!(f.context.get(*a..*b).is_some());
        }
        // 같은 수의 낱말이 모인 곳이 여럿이면 드문 낱말이 있는 곳
        let t = format!("고결 기술이전 계약서. 양수인 고결 주식회사. {} 이전 대상 특허: 제10-2345678호 외 2건", "본문 ".repeat(60));
        let f = find(&t, &terms(&[(&["고결"], 2.0), (&["이전"], 2.0), (&["특허"], 2.0)]), &[]).unwrap();
        assert!(f.context.contains("특허"), "{}", f.context);
        // 낱말이 하나만 모이면 구절 없음 ('찾은 곳' 목록과 같음)
        assert!(find("고결 관련 메모", &terms(&[(&["고결"], 3.0), (&["계약"], 2.0)]), &[]).is_none());
    }
}
