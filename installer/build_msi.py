"""깃털 찾기 MSI 만들기 (wixl + 한글 바꿔 넣기)

  python3 installer/build_msi.py <FeatherFind.exe> <출력.msi>

wixl 은 한글 글자를 MSI 에 바로 못 넣어서 KO_* 자리표시로 만든 뒤,
표(Property·Shortcut·LaunchCondition)를 꺼내 한글로 바꿔 다시 넣음 (데이터베이스 코드 페이지 949 — 파일 안에는 CP949로 저장됨)
"""
import os, re, subprocess, sys, tempfile

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
KO = {
    'KO_NAME': '깃털 찾기',
    'Manufacturer\tFeatherX': 'Manufacturer\t깃털x',
    'KO_SHORTCUT': 'FFIND~1|깃털 찾기',
    'KO_DESC': 'PC 파일 이름·문서 내용 검색',
    'KO_NEWER': '더 새로운 깃털 찾기가 이미 설치되어 있습니다.',
}

def main():
    exe, out = sys.argv[1], sys.argv[2]
    ver = re.search(r'^version\s*=\s*"([^"]+)"', open(os.path.join(ROOT, 'Cargo.toml'), encoding='utf-8').read(), re.M).group(1)
    tmp = tempfile.mkdtemp()
    raw = os.path.join(tmp, 'raw.msi')
    subprocess.run(['wixl', '-a', 'x64', '-D', f'Version={ver}', '-D', f'Root={ROOT}', '-D', f'Exe={os.path.abspath(exe)}',
                    '-o', raw, os.path.join(ROOT, 'installer', 'FeatherFind.wxs')], check=True)
    # 코드 페이지 949 로
    with open(os.path.join(tmp, '_ForceCodepage.idt'), 'wb') as f:
        f.write(b'\r\n\r\n949\t_ForceCodepage\r\n')
    subprocess.run(['msibuild', raw, '-i', '_ForceCodepage.idt'], cwd=tmp, check=True)
    for table in ['Property', 'Shortcut', 'LaunchCondition']:
        txt = subprocess.run(['msiinfo', 'export', raw, table], capture_output=True, check=True).stdout.decode('utf-8')
        lines = txt.split('\r\n')
        for k, v in KO.items():
            lines = [l.replace(k, v) for l in lines]
        # libmsi 는 UTF-8 로 읽어 데이터베이스 코드 페이지(949)로 저장함
        with open(os.path.join(tmp, f'{table}.idt'), 'wb') as f:
            f.write('\r\n'.join(lines).encode('utf-8'))
        subprocess.run(['msibuild', raw, '-i', f'{table}.idt'], cwd=tmp, check=True)
    # 확인: 자리표시가 남지 않았는지
    for table in ['Property', 'Shortcut', 'LaunchCondition']:
        b = subprocess.run(['msiinfo', 'export', raw, table], capture_output=True, check=True).stdout
        assert b'KO_' not in b, table
    import olefile
    o = olefile.OleFileIO(raw)
    blob = b''.join(o.openstream(x).read() for x in o.listdir())
    o.close()
    assert '깃털 찾기'.encode('cp949') in blob, 'CP949 한글이 없음'

    os.replace(raw, out)
    print(out, os.path.getsize(out))

if __name__ == '__main__':
    main()
