#!/usr/bin/env python3
"""Check that release shrinking and native linking kept both sides of USB serial JNI."""

import re
import subprocess
import sys
import tempfile
import zipfile
from pathlib import Path


def verify(apk):
    bridge = b"Lfun/fangxx/maxcom/UsbSerial"
    expected = {bridge + b";", bridge + b"$Connection;", b"pollOpen"}
    symbol = "Java_fun_fangxx_maxcom_UsbSerial_install"
    with zipfile.ZipFile(apk) as package, tempfile.TemporaryDirectory() as tmp:
        names = package.namelist()
        for name in names:
            if re.fullmatch(r"classes\d*\.dex", name):
                dex = package.read(name)
                expected = {key for key in expected if key + b"\0" not in dex}
        if expected:
            raise SystemExit(f"{apk}: missing USB serial DEX entries: {sorted(expected)}")
        libs = [name for name in names if re.fullmatch(r"lib/[^/]+/libmaxcom(?:_lib)?\.so", name)]
        if not libs:
            raise SystemExit(f"{apk}: missing MAXCOM native library")
        so = Path(tmp) / "lib.so"
        for lib in libs:
            so.write_bytes(package.read(lib))
            table = subprocess.check_output(["readelf", "--dyn-syms", "--wide", str(so)], text=True)
            if not any(row.endswith(" " + symbol) and " UND " not in row for row in table.splitlines()):
                raise SystemExit(f"{apk}: missing {symbol} from {lib}")
            print(f"{apk}: USB serial JNI export found in {lib}")


if __name__ == "__main__":
    if len(sys.argv) != 2:
        raise SystemExit("usage: python3 verify-apk.py PATH_TO_APK")
    verify(sys.argv[1])
