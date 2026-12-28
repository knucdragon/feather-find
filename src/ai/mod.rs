//! AI로 찾기 — 질문을 검색 조건으로 바꿈 (ChatGPT 플랜 사용량으로)
//!
//! 1단계: 질문 글만 ChatGPT 에 보내 '낱말 묶음 + 조건' 계획을 받고, 찾기는 PC 안 색인으로 함.
//!        문서 내용은 PC 밖으로 나가지 않음.
//! 2단계(설정에서 켤 때만): 찾은 결과 위쪽 후보의 이름·폴더·고친 날·본문 일부를 보내
//!        질문에 가장 맞는 파일을 골라 받음.

pub mod chatgpt;
pub mod plan;
pub mod rerank;

pub use chatgpt::{AiError, ChatGpt, View};
pub use plan::Plan;

/// 질문 → AI 계획 (뒤 스레드에서 부름)
pub fn ask_plan(g: &ChatGpt, question: &str, now: u64) -> Result<Plan, AiError> {
    let text = g.ask(&plan::instructions(now), question)?;
    plan::from_ai(&text, now).ok_or_else(|| AiError::Other("bad_plan".into(), "AI 답을 검색 조건으로 바꾸지 못했어요".into()))
}

/// 후보 → AI가 고른 파일 (뒤 스레드에서 부름)
pub fn ask_rerank(g: &ChatGpt, question: &str, cands: &[rerank::Cand], now: u64) -> Result<rerank::Picks, AiError> {
    let text = g.ask(&rerank::instructions(), &rerank::input(question, cands, now))?;
    rerank::from_ai(&text, cands.len()).ok_or_else(|| AiError::Other("bad_picks".into(), "AI 답에서 고른 파일을 읽지 못했어요".into()))
}
