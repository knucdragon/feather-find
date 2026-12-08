"""CI 시험용 문서·폴더 만들기 (python tools/ci_samples.py <폴더>)"""
import os, sys, zipfile, urllib.request
sys.stdout.reconfigure(encoding="utf-8")
out = sys.argv[1]
os.makedirs(out, exist_ok=True)
from docx import Document
from openpyxl import Workbook
from pptx import Presentation
from fpdf import FPDF
d = Document(); d.add_heading('2026 SEED Lab 운영계획', 1); d.add_paragraph('seed lab 기술이전 성과와 운영 예산을 정리함.'); d.save(os.path.join(out, 'SEED_LAB 운영계획.docx'))
wb = Workbook(); ws = wb.active; ws['A1'] = 'SEED-LAB 참가기업'; ws['A2'] = '고결 주식회사'; wb.save(os.path.join(out, '투자 현황.xlsx'))
p = Presentation(); s = p.slides.add_slide(p.slide_layouts[1]); s.shapes.title.text = '모두의 창업'; s.placeholders[1].text = '멘토링과 seed lab 연계'; p.save(os.path.join(out, '발표.pptx'))
sec = ('<?xml version="1.0" encoding="UTF-8"?><hs:sec xmlns:hs="http://www.hancom.co.kr/hwpml/2011/section" '
       'xmlns:hp="http://www.hancom.co.kr/hwpml/2011/paragraph"><hp:p><hp:run><hp:t>창업기획자 등록 신청 — SEED</hp:t></hp:run>'
       '<hp:run><hp:t> Lab 운영계획</hp:t></hp:run></hp:p></hs:sec>')
with zipfile.ZipFile(os.path.join(out, '2027 사업계획서.hwpx'), 'w') as z:
    z.writestr('mimetype', 'application/hwp+zip'); z.writestr('Contents/section0.xml', sec)
open(os.path.join(out, 'SEED_LAB 결과.txt'), 'wb').write('회의록 seed lab 후속'.encode('cp949'))
open(os.path.join(out, 'lab_seed 메모.txt'), 'w', encoding='utf-8').write('순서가 다른 이름')
font = r'C:\Windows\Fonts\malgun.ttf' if os.name == 'nt' else '/usr/share/fonts/truetype/nanum/NanumGothic.ttf'
pdf = FPDF(); pdf.add_page(); pdf.add_font('K', fname=font); pdf.set_font('K', size=12)
pdf.multi_cell(0, 8, '창업도약패키지 신청서\nSEED LAB 멘토 기관 운영계획'); pdf.output(os.path.join(out, '신청서.pdf'))
# 글자 판독 시험: 글자를 그린 그림, 그 그림만 든 스캔 PDF, 깃털 캡처처럼 판독 결과를 넣어 둔 PNG
from PIL import Image, ImageDraw, ImageFont
from PIL.PngImagePlugin import PngInfo
im = Image.new('RGB', (1600, 700), 'white'); dr = ImageDraw.Draw(im)
f1 = ImageFont.truetype(font, 64); f2 = ImageFont.truetype(font, 56)
dr.text((60, 80), '스캔 문서 판독 시험', fill='black', font=f1)
dr.text((60, 260), 'SEED LAB OCR CHECK 2026', fill='black', font=f2)
dr.text((60, 440), '창업기획자 운영계획 검토', fill='black', font=f2)
im.save(os.path.join(out, '판독시험.png'))
# 작은 그림: 판독할 때 두 배로 키움 → 낱말 자리를 원본 좌표로 되돌리는지 확인
im3 = Image.new('RGB', (700, 300), 'white'); ImageDraw.Draw(im3).text((40, 100), 'SEED LAB 2026', fill='black', font=f2)
# 깃털파인더는 20KB 미만 그림을 스스로 판독하지 않음 → 글자와 떨어진 아래쪽에 무늬를 넣어 파일을 키움
im3.paste(Image.frombytes('L', (700, 70), __import__('random').Random(7).randbytes(700 * 70)).convert('RGB'), (0, 230))
im3.save(os.path.join(out, '작은 판독.png'))
pdf2 = FPDF(); pdf2.add_page(); pdf2.image(os.path.join(out, '판독시험.png'), x=10, y=20, w=190); pdf2.output(os.path.join(out, '스캔본.pdf'))
meta = PngInfo(); meta.add_itxt('FeatherX:OCR', '{"v":1,"lang":"ko","w":[[1,1,9,9,0,"운영"],[10,1,19,9,0,"계획"],[1,20,9,29,1,"SEED"]]}')
meta.add_itxt('FeatherX:Source', '{"v":1,"source":"feather-capture","app":"chrome","title":"시험 창","url":"https://example.com/a","time":1765170000000}')
Image.new('RGB', (300, 200), (240, 240, 240)).save(os.path.join(out, '캡처 기록.png'), pnginfo=meta)
try:
    urllib.request.urlretrieve('https://raw.githubusercontent.com/hahnlee/hwp.js/main/packages/parser/src/__tests__/data/basicsReport.hwp', os.path.join(out, '보고서 예제.hwp'))
except Exception as e:
    print('HWP 예제 받기 실패', e)
# 260자 넘는 깊은 경로
deep = out
for k in range(7):
    deep = os.path.join(deep, f'아주긴폴더이름_{k}_' + 'x' * 30)
long = '\\\\?\\' + os.path.abspath(deep) if os.name == 'nt' else deep
os.makedirs(long, exist_ok=True)
open(os.path.join(long, 'SEED_LAB 깊은 곳.txt'), 'w', encoding='utf-8').write('깊은 곳의 seed lab')
print('만든 경로 길이', len(os.path.join(deep, 'SEED_LAB 깊은 곳.txt')))
