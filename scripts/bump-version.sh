#!/usr/bin/env bash
# Bump wireproxy-control version across Cargo manifests, lockfiles and web package files.
# Usage:
#   scripts/bump-version.sh 0.8.4
#   scripts/bump-version.sh patch|minor|major
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

current="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
if [[ -z "$current" ]]; then
  echo "Could not read current version from Cargo.toml" >&2
  exit 1
fi

arg="${1:-}"
if [[ -z "$arg" ]]; then
  echo "Current version: $current" >&2
  echo "Usage: scripts/bump-version.sh <version|patch|minor|major>" >&2
  exit 1
fi

if [[ "$arg" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
  next="$arg"
else
  IFS='.' read -r major minor patch <<<"$current"
  case "$arg" in
    patch) patch=$((patch + 1)) ;;
    minor) minor=$((minor + 1)); patch=0 ;;
    major) major=$((major + 1)); minor=0; patch=0 ;;
    *) echo "Invalid argument: $arg (expected X.Y.Z or patch|minor|major)" >&2; exit 1 ;;
  esac
  next="$major.$minor.$patch"
fi

if [[ "$next" == "$current" ]]; then
  echo "Version is already $current" >&2
  exit 1
fi

echo "Bumping version: $current -> $next"

pick_python() {
  local c
  for c in python3 python py /c/Users/devcu/AppData/Local/Python/pythoncore-3.14-64/python.exe; do
    if command -v "$c" >/dev/null 2>&1; then
      if "$c" -c "import json, pathlib, re, sys" >/dev/null 2>&1; then
        echo "$c"
        return 0
      fi
    elif [[ -x "$c" ]]; then
      if "$c" -c "import json, pathlib, re, sys" >/dev/null 2>&1; then
        echo "$c"
        return 0
      fi
    fi
  done
  return 1
}

python_cmd="$(pick_python || true)"
if [[ -z "$python_cmd" ]]; then
  echo "Python is required for JSON/lockfile updates" >&2
  exit 1
fi

"$python_cmd" - "$current" "$next" <<'PY'
import json, pathlib, re, sys
current, next_v = sys.argv[1], sys.argv[2]
root = pathlib.Path('.')

def replace_once(path, pattern, repl, flags=0):
    p = root / path
    s = p.read_text(encoding='utf-8')
    new, n = re.subn(pattern, repl, s, count=1, flags=flags)
    if n != 1:
        raise SystemExit(f'{path}: expected 1 match, got {n}')
    if new != s:
        p.write_text(new, encoding='utf-8', newline='\n')
        print(f'updated {path}')

def replace_lock_package(path, name, version):
    p = root / path
    if not p.exists():
        return
    s = p.read_text(encoding='utf-8')
    pattern = re.compile(r'(\[\[package\]\]\nname = "' + re.escape(name) + r'"\nversion = ")([^"]+)(")', re.M)
    m = pattern.search(s)
    if not m:
        raise SystemExit(f'{path}: package {name} not found')
    if m.group(2) == version:
        print(f'ok {path} ({name} already {version})')
        return
    new = pattern.sub(r'\g<1>' + version + r'\g<3>', s, count=1)
    p.write_text(new, encoding='utf-8', newline='\n')
    print(f'updated {path} ({name})')

replace_once('Cargo.toml', r'(?m)^version = "[^"]+"', f'version = "{next_v}"')
replace_once('router/Cargo.toml', r'(?m)^version = "[^"]+"', f'version = "{next_v}"')

replace_lock_package('Cargo.lock', 'wireproxy-control', next_v)
replace_lock_package('router/Cargo.lock', 'wireproxy-control', next_v)
replace_lock_package('router/Cargo.lock', 'wireproxy-router', next_v)

pkg = root / 'web/package.json'
data = json.loads(pkg.read_text(encoding='utf-8'))
if data.get('version') != next_v:
    data['version'] = next_v
    pkg.write_text(json.dumps(data, ensure_ascii=False, indent=2) + '\n', encoding='utf-8', newline='\n')
    print('updated web/package.json')
else:
    print('ok web/package.json')

lock = root / 'web/package-lock.json'
data = json.loads(lock.read_text(encoding='utf-8'))
changed = False
if data.get('version') != next_v:
    data['version'] = next_v; changed = True
packages = data.get('packages')
if isinstance(packages, dict) and '' in packages and isinstance(packages[''], dict):
    if packages[''].get('version') != next_v:
        packages['']['version'] = next_v; changed = True
if changed:
    lock.write_text(json.dumps(data, ensure_ascii=False, indent=2) + '\n', encoding='utf-8', newline='\n')
    print('updated web/package-lock.json')
else:
    print('ok web/package-lock.json')
PY

echo "Done. New version: $next"
