#!/usr/bin/env python3
"""Render an SVG icon with an installed Chrome or Chromium browser."""

import argparse
import html
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
from png_crop import crop


def browser_path(explicit):
    if explicit:
        return shutil.which(explicit) or (explicit if Path(explicit).is_file() else None)
    names = ("google-chrome", "google-chrome-stable", "chromium", "chromium-browser", "chrome")
    candidates = [shutil.which(name) for name in names]
    if sys.platform == "win32":
        for root in (os.environ.get("PROGRAMFILES"), os.environ.get("PROGRAMFILES(X86)"), os.environ.get("LOCALAPPDATA")):
            if root:
                candidates.append(str(Path(root) / "Google/Chrome/Application/chrome.exe"))
    elif sys.platform == "darwin":
        candidates.append("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome")
    return next((path for path in candidates if path and Path(path).is_file()), None)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("svg", type=Path, help="source SVG")
    parser.add_argument("output", type=Path, help="output PNG")
    parser.add_argument("--platform", required=True, choices=("linux", "windows", "macos"))
    parser.add_argument("--size", type=int, default=512, help="square output size (default: 512)")
    parser.add_argument("--browser", help="path to Chrome or Chromium")
    args = parser.parse_args()
    if not 1 <= args.size <= 8192:
        parser.error("--size must be between 1 and 8192")
    browser = browser_path(args.browser)
    if not browser:
        parser.error("Chrome/Chromium not found; install one or supply --browser")

    source = args.svg.resolve(strict=True)
    svg = source.read_text(encoding="utf-8-sig")
    for platform in ("linux", "windows", "macos"):
        svg = svg.replace(f"is-{platform}", "1" if platform == args.platform else "0")
    output = args.output.resolve()
    output.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="local-view-icon-") as temporary:
        temp = Path(temporary)
        screenshot = temp / "icon.png"
        # A base URL preserves relative references in the original SVG.
        page = temp / "icon.html"
        page.write_text(
            '<!doctype html><meta charset="utf-8"><base href="'
            + html.escape(source.parent.as_uri() + "/", quote=True)
            + '"><style>html,body{margin:0;width:100%;height:100%;overflow:hidden}'
            + f'body>svg{{width:{args.size}px!important;height:{args.size}px!important;transform:none!important;display:block}}</style>' + svg,
            encoding="utf-8",
        )
        command = [browser, "--headless=new", "--disable-gpu", "--hide-scrollbars",
                   "--default-background-color=00000000", "--force-device-scale-factor=1",
                   f"--user-data-dir={temp / 'profile'}", f"--window-size={max(args.size, 500)},{args.size + 200}",
                   f"--screenshot={screenshot}", page.as_uri()]
        result = subprocess.run(command, capture_output=True, text=True)
        if result.returncode or not screenshot.is_file():
            raise RuntimeError(result.stderr.strip() or "Chrome failed to render the icon")
        crop(screenshot, args.size)
        shutil.copyfile(screenshot, output)
    print(output)


if __name__ == "__main__":
    try:
        main()
    except (OSError, RuntimeError, ValueError) as error:
        sys.exit(str(error))
