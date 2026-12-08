# 깃털 캡처 연동 표본

깃털 캡처 0.1.6 자체 시험(`/shot`)이 윈도에서 실제 저장·판독 흐름으로 만든 파일 그대로임 (screenshots-0.1.6.zip 의 interop 폴더).

- `*.png` — iTXt `FeatherX:Source`·`FeatherX:OCR`
- `*.jpg` — XMP `featherx:Source`·`featherx:OCR`
- `image-text.db` — 깃털x 공용 그림 글자 색인 (WAL 모드, 닫힌 상태). 경로는 러너의 짧은 이름(`RUNNER~1`)으로 기록됨
- BMP(1,728,054바이트)는 크기 때문에 빼고, 시험에서 같은 크기 파일을 만들어 색인으로만 찾음

깃털 캡처의 기록 꼴이 바뀌면 이 파일을 새로 받아 바꾸고 `content::ocr::tests::real_capture_files` 를 돌림.
