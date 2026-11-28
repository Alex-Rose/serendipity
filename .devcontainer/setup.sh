#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/.."

# mise, then the tools pinned in mise.toml (gitleaks, used by the pre-commit hook).
if ! command -v mise >/dev/null; then
  curl -fsSL https://mise.run | sh
fi
export PATH="$HOME/.local/bin:$HOME/.local/share/mise/shims:$PATH"
mise trust --yes
mise install
grep -q 'mise/shims' ~/.bashrc || echo 'export PATH="$HOME/.local/bin:$HOME/.local/share/mise/shims:$PATH"' >> ~/.bashrc

# Extractor: system libraries for Chromium first, then npm install
# (its postinstall downloads the browser, its prepare sets core.hooksPath).
(cd extractor && npx --yes playwright install-deps chromium && npm install)

# Web
(cd web && npm install)

# Server: depends on the built extractor (file:../extractor), so build that first.
(cd extractor && npm run build)
(cd server && npm install)
