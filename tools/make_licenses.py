"""exe에 들어가는 크레이트의 라이선스 원문을 모아 THIRD-PARTY-LICENSES.txt를 만든다.

의존성을 바꾼 뒤 저장소 폴더에서 실행한다: python tools/make_licenses.py
"""

import json
import subprocess
from pathlib import Path

TARGET = "x86_64-pc-windows-msvc"


def cargo(*args):
    return subprocess.run(["cargo", *args], check=True, capture_output=True, encoding="utf8").stdout


tree = cargo("tree", "--target", TARGET, "-e", "normal,no-proc-macro", "--prefix", "none", "-f", "{p}")
used = {tuple(line.split()[:2]) for line in tree.splitlines() if line.strip()}
packages = json.loads(cargo("metadata", "--format-version", "1", "--filter-platform", TARGET))["packages"]

texts = {}
for package in sorted(packages, key=lambda x: x["name"]):
    if (package["name"], "v" + package["version"]) not in used or package["source"] is None:
        continue
    folder = Path(package["manifest_path"]).parent
    files = sorted(x for x in folder.iterdir() if x.is_file() and x.name.upper().startswith(("LICENSE", "COPYING", "NOTICE")))
    if not files:
        raise SystemExit(f"{package['name']}의 라이선스 파일이 없습니다. 직접 확인하세요.")
    title = f"{package['name']} {package['version']} ({package['license']})"
    for file in files:
        # 같은 원문은 한 번만 싣는다.
        texts.setdefault(file.read_text("utf8").replace("\r\n", "\n").strip(), []).append(title)

line = "=" * 72
parts = ["Hossam App Manager에 포함된 오픈소스 소프트웨어의 라이선스입니다."]
for text, names in texts.items():
    parts.append("\n".join([line, *dict.fromkeys(names), line, "", text]))
Path("THIRD-PARTY-LICENSES.txt").write_text("\n\n".join(parts) + "\n", "utf8", newline="\n")
print(f"원문 {len(texts)}개")
