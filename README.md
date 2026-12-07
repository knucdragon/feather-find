# 깃털 찾기 (FeatherFind)

깃털x — PC 안 파일 이름과 문서 속 글자를 치는 대로 바로 찾는 검색기. 레퍼런스는 locate32.

## 대원칙
- 가볍고 빠르게 — 파일 목록을 메모리에 두고 여러 코어로 동시에 훑음 (100만 개 기준 수십 ms)
- 웹 검색처럼 — 관련도 순 결과, 이름·위치·문서 속 앞뒤 문장(검색어 강조)
- 띄어 쓴 그대로 찾기가 기본 — `SEED LAB` 은 SEED·LAB 이 붙은 것만 (`seed_lab`·`SEED-LAB`·`SEEDLAB` 포함). '낱말 따로'로 바꿀 수 있음
- 제목 일치·내용 일치를 구분해 보여 주고, 문서 내용 결과를 볼지 사용자가 고름
- 다른 작업을 방해하지 않게 — 훑기·글자 뽑기는 낮은 입출력 우선순위, 글자 뽑기는 따로 띄운 작업 프로세스에서(메모리 상한·시간 제한)
- 디자인 — 제목 페이퍼로지, 본문 프리텐다드, 아이콘 토스페이스, 밝은·어두운 테마, 제목 줄 없이 넓게

## 기능
- 파일 이름 검색: 여러 낱말, `"따옴표"`, `-빼기`, 초성(`ㅅㅇㄱㅎ`), 와일드카드(`*.pdf`), `ext:hwp`, 경로(`문서\계약`)
- 문서 내용 검색: HWP·HWPX·DOCX·XLSX·PPTX·ODF·PDF·RTF·HTML·글 파일(UTF-8·UTF-16·CP949)
  - 두 글자 조각(바이그램) 색인으로 후보를 좁히고 본문에서 다시 확인 — 띄어쓰기·붙임표 차이는 무시
- 모든 드라이브: 로컬·USB·네트워크·클라우드(네이버 MYBOX·구글 드라이브 등). 사용자 권한으로 돌아 가상 드라이브도 보임
  - 클라우드 전용 파일은 내용을 읽지 않음(내려받기 방지). 클라우드 드라이브의 '내용'을 켜면 내려받아 읽음
  - 감시가 안 되는 드라이브는 30분마다 다시 확인
- 바뀐 파일은 바로 반영(폴더 감시), 다시 켜면 저장해 둔 목록을 불러와 바로 검색
- 알림 영역 상주, 어디서든 Ctrl+Alt+F, Enter 열기 · Ctrl+Enter 폴더 열기 · Ctrl+Shift+C 경로 복사 · 목록에서 Ctrl+C 파일 복사

## 구조
| 파일 | 하는 일 |
|---|---|
| `src/index.rs` | 드라이브(조각)별 열 단위 색인, 저장·불러오기(손상 확인) |
| `src/query.rs` | 검색어 해석, 구절·초성·와일드카드 맞추기, 점수 |
| `src/search.rs` | 병렬 이름 검색, 최근 문서, 정렬 |
| `src/scan.rs` | FindFirstFileExW 병렬 훑기, 드라이브 목록·클라우드 판별 |
| `src/engine.rs` | 불러오기·훑기·감시·저장, 내용 색인 대기열, 검색 요청 처리 |
| `src/content/` | 글자 뽑기(HWP 레코드 해석, ZIP·XML, PDF), SQLite FTS5 바이그램 색인, 작업 프로세스 |
| `src/ui/` | egui 화면 (테마·토스페이스 아이콘·날짜 형식) |
| `src/win.rs` | 한 번만 실행, 알림 영역, 전역 단축키 |
| `src/selftest.rs` | CI 자동 시험 (`--selftest <폴더>`) |
| `installer/` | WiX 5 MSI (사용자별 설치, 코드 페이지 949) |

## 빌드
- CI: main 에 올리면 GitHub Actions 가 리눅스에서 윈도용 실행 파일(아이콘·버전 정보 포함)을 만들고, 윈도 서버에서 WiX 5 로 MSI 를 만든 뒤 단위 시험·자동 시험·설치/실행/지우기 시험을 돌림
  - 기록: `ci-logs` 브랜치 · 시험을 통과한 설치 파일: `release` 브랜치 (`FeatherFind-<버전>.msi`, `latest.json`)
  - 버전은 `Cargo.toml` 의 version
- 로컬(리눅스): `./build_win.sh` (실행 파일만)
- 시험: `cargo test --release`, 100만 개 속도 `cargo test --release bench_million -- --nocapture --ignored`

## 데이터
- `%LOCALAPPDATA%\FeatherFind` — `index\*.ffi`(파일 목록), `content.db`(문서 내용), `settings.json`, `log.txt`
- 지우면(MSI) 프로그램을 끄고 위 폴더와 시작 프로그램 등록을 정리함

## 라이선스
- 글꼴: 프리텐다드·페이퍼로지(SIL OFL 1.1, 자주 쓰는 글자만 남겨 넣음) — `assets/fonts`
- 아이콘: 토스페이스(원본 SVG 그대로 넣고 실행 중에 그림) — `assets/tossface/LICENSE.txt`
