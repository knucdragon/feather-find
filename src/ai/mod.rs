//! AI로 찾기 — 질문을 검색 조건으로 바꿈 (ChatGPT 플랜 사용량으로)
//!
//! 1단계: 질문 글만 ChatGPT 에 보내 '낱말 묶음 + 조건' 계획을 받고, 찾기는 PC 안 색인으로 함.
//!        문서 내용은 PC 밖으로 나가지 않음.
//! 관련도: 질문 속 개념이 이름·본문에 얼마나 들어 있는지 PC 안에서 % 로 매김 (score.rs).
//! 정보 찾기: "누구 휴대폰 번호"처럼 문서 속 정보를 물으면 본문에서 이름 곁의 번호·주소를 뽑아 답으로 보임 (answer.rs).
//! 2단계(설정에서 켤 때만): 찾은 결과 위쪽 후보의 이름·폴더·고친 날·본문 일부를 보내
//!        ChatGPT가 후보마다 관련도를 매기고, PC 안 관련도와 섞음.

pub mod answer;
pub mod chatgpt;
pub mod plan;
pub mod rerank;
pub mod score;
pub mod spell;

pub use chatgpt::{AiError, ChatGpt, View};
pub use plan::Plan;

/// 질문 → AI 계획 (뒤 스레드에서 부름)
pub fn ask_plan(g: &ChatGpt, question: &str, now: u64) -> Result<Plan, AiError> {
    let text = g.ask(&plan::instructions(now), question)?;
    plan::from_ai(&text, now).ok_or_else(|| AiError::Other("bad_plan".into(), "AI 답을 검색 조건으로 바꾸지 못했어요".into()))
}

/// 후보 → AI가 매긴 관련도 (뒤 스레드에서 부름)
pub fn ask_judge(g: &ChatGpt, question: &str, cands: &[rerank::Cand], now: u64) -> Result<rerank::Scores, AiError> {
    let text = g.ask(&rerank::instructions(), &rerank::input(question, cands, now))?;
    rerank::from_ai(&text, cands.len()).ok_or_else(|| AiError::Other("bad_scores".into(), "AI 답에서 관련도를 읽지 못했어요".into()))
}
