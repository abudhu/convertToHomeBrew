#!/usr/bin/env python3
"""
brew-migrate: scan /Applications for apps that are also available as Homebrew
casks and offer to replace them — preserving your settings in ~/Library.

Usage:
    python3 ~/brew-migrate.py                # dry-run report
    python3 ~/brew-migrate.py --apply        # interactive replace
    python3 ~/brew-migrate.py --apply --backup --yes
    python3 ~/brew-migrate.py --include-fuzzy

Settings safety:
    Only the .app bundle is moved to the Trash. Files in ~/Library
    (Preferences, Application Support, Containers, Caches) are untouched,
    so the brew-installed version picks up your existing settings.

    Pass --backup to also copy preference files to ~/brew-migrate-backups/
    before each replace, as an extra safety net.
"""

from __future__ import annotations

import argparse
import json
import plistlib
import shutil
import subprocess
import sys
import urllib.request
from datetime import datetime
from pathlib import Path

CASK_API = "https://formulae.brew.sh/api/cask.json"
APP_DIRS = [
    Path("/Applications"),
    Path("/Applications/Utilities"),
    Path.home() / "Applications",
]
BACKUP_ROOT = Path.home() / "brew-migrate-backups"


class C:
    R = "\033[0m"
    BOLD = "\033[1m"
    DIM = "\033[2m"
    RED = "\033[31m"
    GREEN = "\033[32m"
    YELLOW = "\033[33m"
    BLUE = "\033[34m"
    CYAN = "\033[36m"


def log(msg: str, color: str = "") -> None:
    print(f"{color}{msg}{C.R}")


def _esc(s: str) -> str:
    return s.replace("\\", "\\\\").replace('"', '\\"')


def fetch_casks() -> list[dict]:
    log("Fetching Homebrew cask catalog…", C.DIM)
    req = urllib.request.Request(
        CASK_API, headers={"User-Agent": "brew-migrate/1.0"}
    )
    with urllib.request.urlopen(req, timeout=30) as r:
        return json.load(r)


def index_casks(casks: list[dict]) -> tuple[dict, dict]:
    """Return (by_app_filename, by_display_name) → list of cask tokens."""
    by_app: dict[str, list[str]] = {}
    by_name: dict[str, list[str]] = {}
    for cask in casks:
        token = cask.get("token")
        if not token:
            continue
        for art in cask.get("artifacts") or []:
            if not isinstance(art, dict):
                continue
            for app in art.get("app") or []:
                if isinstance(app, str):
                    by_app.setdefault(app.lower(), []).append(token)
                elif isinstance(app, dict):
                    for src, meta in app.items():
                        by_app.setdefault(src.lower(), []).append(token)
                        if isinstance(meta, dict) and meta.get("target"):
                            by_app.setdefault(
                                str(meta["target"]).lower(), []
                            ).append(token)
        for n in cask.get("name") or []:
            if isinstance(n, str):
                by_name.setdefault(n.lower(), []).append(token)
    return by_app, by_name


def installed_casks() -> set[str]:
    try:
        out = subprocess.check_output(
            ["brew", "list", "--cask"], text=True, stderr=subprocess.DEVNULL
        )
        return set(out.split())
    except (FileNotFoundError, subprocess.CalledProcessError):
        return set()


def app_info(app_path: Path) -> dict:
    plist = app_path / "Contents" / "Info.plist"
    if not plist.exists():
        return {}
    try:
        with open(plist, "rb") as f:
            data = plistlib.load(f)
        return {
            "bundle_id": data.get("CFBundleIdentifier"),
            "name": data.get("CFBundleName") or app_path.stem,
            "version": data.get("CFBundleShortVersionString"),
        }
    except Exception:
        return {}


def is_mas(app_path: Path) -> bool:
    return (app_path / "Contents" / "_MASReceipt").exists()


def is_apple(info: dict) -> bool:
    bid = (info.get("bundle_id") or "").lower()
    return bid.startswith("com.apple.")


def quit_app(name: str) -> None:
    """Quit by application name without launching it if it isn't running."""
    n = _esc(name)
    script = f'''
        try
            tell application "{n}"
                if it is running then quit
            end tell
        end try
        delay 1
    '''
    subprocess.run(
        ["osascript", "-e", script], check=False, capture_output=True
    )


def move_to_trash(path: Path) -> subprocess.CompletedProcess:
    """Move a path to the user's Trash via Finder (with Put-Back support)."""
    posix = _esc(str(path))
    script = f'tell application "Finder" to delete POSIX file "{posix}"'
    return subprocess.run(
        ["osascript", "-e", script], capture_output=True, text=True
    )


def backup_prefs(info: dict, dest: Path) -> list[str]:
    bid = info.get("bundle_id") or ""
    name = info.get("name") or ""
    home = Path.home()
    candidates: list[Path] = []
    if bid:
        candidates += [
            home / "Library/Preferences" / f"{bid}.plist",
            home / "Library/Application Support" / bid,
            home / "Library/Containers" / bid,
            home / "Library/Group Containers" / bid,
            home / "Library/HTTPStorages" / bid,
            home / "Library/Saved Application State" / f"{bid}.savedState",
        ]
    if name:
        candidates += [home / "Library/Application Support" / name]

    copied: list[str] = []
    dest.mkdir(parents=True, exist_ok=True)
    for src in candidates:
        if not src.exists():
            continue
        target = dest / src.name
        try:
            if src.is_dir():
                shutil.copytree(src, target, dirs_exist_ok=True, symlinks=True)
            else:
                shutil.copy2(src, target)
            copied.append(str(src))
        except Exception as e:
            log(f"     backup of {src} failed: {e}", C.YELLOW)
    return copied


def find_candidates(by_app, by_name, installed, include_fuzzy):
    candidates = []
    skipped_managed = []
    for d in APP_DIRS:
        if not d.exists():
            continue
        for app in sorted(d.glob("*.app")):
            info = app_info(app)
            if is_mas(app) or is_apple(info):
                continue
            tokens = list(dict.fromkeys(by_app.get(app.name.lower(), [])))
            confidence = "exact" if tokens else None
            if not tokens and include_fuzzy and info.get("name"):
                tokens = list(
                    dict.fromkeys(by_name.get(info["name"].lower(), []))
                )
                confidence = "name" if tokens else None
            if not tokens:
                continue
            already = [t for t in tokens if t in installed]
            if already:
                skipped_managed.append((app, already))
                continue
            candidates.append((app, info, tokens, confidence))
    return candidates, skipped_managed


def main() -> int:
    ap = argparse.ArgumentParser(
        description="Replace manually-installed Mac apps with their Homebrew cask equivalents (settings preserved).",
        formatter_class=argparse.RawDescriptionHelpFormatter,
        epilog=__doc__,
    )
    ap.add_argument(
        "--apply",
        action="store_true",
        help="Actually perform replacements (default: dry-run report only)",
    )
    ap.add_argument(
        "--yes",
        action="store_true",
        help="Skip per-app confirmation prompts (use with --apply)",
    )
    ap.add_argument(
        "--backup",
        action="store_true",
        help=f"Copy ~/Library preferences to {BACKUP_ROOT} before each replace",
    )
    ap.add_argument(
        "--include-fuzzy",
        action="store_true",
        help="Also include lower-confidence matches based on display name",
    )
    args = ap.parse_args()

    if not shutil.which("brew"):
        sys.exit("Homebrew (brew) not found in PATH. Install from https://brew.sh first.")

    casks = fetch_casks()
    by_app, by_name = index_casks(casks)
    installed = installed_casks()

    log(
        f"Indexed {len(casks)} casks. {len(installed)} cask(s) already installed.\n",
        C.DIM,
    )

    candidates, skipped_managed = find_candidates(
        by_app, by_name, installed, args.include_fuzzy
    )

    if skipped_managed:
        log(
            f"Already managed by Homebrew ({len(skipped_managed)}):", C.DIM
        )
        for app, toks in skipped_managed:
            log(f"  ✓ {app.name}  (cask: {', '.join(toks)})", C.DIM)
        print()

    if not candidates:
        log("No replaceable apps found. You're all set!", C.GREEN)
        return 0

    log(
        f"Found {len(candidates)} app(s) with Homebrew cask matches:\n",
        C.BOLD,
    )
    for app, info, tokens, conf in candidates:
        v = f" v{info['version']}" if info.get("version") else ""
        bid = (
            f" {C.DIM}[{info['bundle_id']}]{C.R}"
            if info.get("bundle_id")
            else ""
        )
        tag = (
            f"{C.YELLOW}name-match{C.R}"
            if conf == "name"
            else f"{C.GREEN}exact{C.R}"
        )
        log(f"  • {C.BOLD}{app.name}{C.R}{v}{bid}  ({tag})")
        for t in tokens:
            print(f"      → brew install --cask {C.CYAN}{t}{C.R}")
    print()

    if not args.apply:
        log(
            "Dry-run only. Re-run with --apply to perform replacements.",
            C.YELLOW,
        )
        log("  Add --backup to snapshot ~/Library settings first.", C.DIM)
        log("  Add --yes to skip per-app confirmation.", C.DIM)
        return 0

    replaced = failed = skipped = 0
    for app, info, tokens, conf in candidates:
        if len(tokens) > 1:
            log(
                f"⚠ {app.name}: ambiguous (matches {', '.join(tokens)}); skipping. Run manually.",
                C.YELLOW,
            )
            skipped += 1
            continue
        token = tokens[0]

        if not args.yes:
            try:
                ans = input(
                    f"Replace {C.BOLD}{app.name}{C.R} with `brew install --cask {C.CYAN}{token}{C.R}`? [y/N/q] "
                ).strip().lower()
            except EOFError:
                break
            if ans == "q":
                break
            if ans != "y":
                skipped += 1
                continue

        if args.backup:
            ts = datetime.now().strftime("%Y%m%d-%H%M%S")
            dest = BACKUP_ROOT / f"{token}-{ts}"
            copied = backup_prefs(info, dest)
            if copied:
                log(
                    f"  ✓ backed up {len(copied)} item(s) → {dest}",
                    C.GREEN,
                )
            else:
                log("  · no preference files found to back up", C.DIM)

        name = app.stem
        log(f"  → quitting {name} (if running)…", C.DIM)
        quit_app(name)

        log(f"  → moving {app} to Trash…", C.DIM)
        r = move_to_trash(app)
        if r.returncode != 0:
            err = (r.stderr or "").strip() or "unknown error"
            log(f"     ⚠ Could not move to Trash: {err}", C.RED)
            log(f"     Try manually: sudo rm -rf '{app}'", C.YELLOW)
            failed += 1
            continue

        log(f"  → brew install --cask {token}", C.DIM)
        r2 = subprocess.run(["brew", "install", "--cask", token])
        if r2.returncode != 0:
            log(
                f"     ⚠ brew install failed (exit {r2.returncode}). Old app is still in Trash.",
                C.RED,
            )
            failed += 1
            continue

        log(f"  ✓ {app.name} now managed by Homebrew\n", C.GREEN)
        replaced += 1

    print()
    log(
        f"Done. Replaced: {replaced}  Failed: {failed}  Skipped: {skipped}",
        C.BOLD,
    )
    if replaced:
        log(
            "Old apps are in your Trash — empty it once you've verified the new versions work.",
            C.DIM,
        )
    return 0 if failed == 0 else 1


if __name__ == "__main__":
    try:
        sys.exit(main())
    except KeyboardInterrupt:
        sys.exit("\nInterrupted.")
