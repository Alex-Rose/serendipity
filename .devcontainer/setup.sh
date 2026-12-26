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

# Server: the pages, then the Rust packages. Its link previews use the
# Chromium that the extractor just installed.
(cd server && npm install && npm run build && cargo fetch)
chromium=$(find ~/.cache/ms-playwright -name chrome-headless-shell -type f | head -n 1)
grep -q SERENDIPITY_CHROMIUM ~/.bashrc || cat >> ~/.bashrc <<EOF
export SERENDIPITY_CHROMIUM="$chromium"
export SERENDIPITY_CHROMIUM_SANDBOX=off
EOF
