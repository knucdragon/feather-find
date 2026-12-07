"""글꼴을 프로그램에 넣기 좋게 줄임 (OFL 글꼴 — 쓰는 글자만 남김)

- 프리텐다드(본문): 자주 쓰는 한글 2,350자(KS X 1001) + 로마자·기호. 드문 글자·한자는 윈도 맑은 고딕으로 대신 그림
- 페이퍼로지(제목): 같은 범위
  python3 tools/prepare_assets.py <프리텐다드·페이퍼로지 원본 폴더>
"""
import os, sys, subprocess
src = sys.argv[1]
out = os.path.join(os.path.dirname(os.path.abspath(__file__)), '..', 'assets', 'fonts')
# KS X 1001 완성형 한글 2,350자
ks = bytes()
chars = []
for hi in range(0xB0, 0xC9):
    for lo in range(0xA1, 0xFF):
        try:
            chars.append(bytes([hi, lo]).decode('euc-kr'))
        except UnicodeDecodeError:
            pass
uni = set(ord(c) for c in chars)
ranges = [(0x20, 0x7E), (0xA0, 0x17F), (0x2000, 0x206F), (0x2190, 0x21FF), (0x2200, 0x22FF), (0x2460, 0x24FF),
          (0x2500, 0x257F), (0x25A0, 0x25FF), (0x2600, 0x26FF), (0x3000, 0x303F), (0x3131, 0x318E), (0x3200, 0x32FF),
          (0xFF01, 0xFF5E), (0x2100, 0x214F)]
for a, b in ranges:
    uni.update(range(a, b + 1))
txt = os.path.join(out, 'subset.txt')
open(txt, 'w').write(','.join('U+%04X' % u for u in sorted(uni)))
for name, dst in [('Pretendard-Regular.otf', 'Pretendard-Regular.otf'), ('Pretendard-SemiBold.otf', 'Pretendard-SemiBold.otf'),
                  ('Paperlogy-6SemiBold.ttf', 'Paperlogy-6SemiBold.ttf')]:
    subprocess.run(['pyftsubset', os.path.join(src, name), f'--unicodes-file={txt}', f'--output-file={os.path.join(out, dst)}',
                    '--layout-features=kern,liga,calt,ccmp,locl,mark,mkmk', '--no-hinting', '--desubroutinize'], check=True)
    print(dst, os.path.getsize(os.path.join(out, dst)))
os.remove(txt)
