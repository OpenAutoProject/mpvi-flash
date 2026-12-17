#!/bin/sh
# Launch the extracted app. Ubuntu 24.04+ blocks unprivileged user namespaces
# for unconfined apps, and a zip cannot install a setuid chrome-sandbox, so use
# --no-sandbox only when the namespace sandbox is actually unavailable.
# The renderer loads local files only, with a CSP and no remote content.
set -e
cd "$(dirname "$0")"

if command -v unshare >/dev/null 2>&1 && ! unshare -Ur true >/dev/null 2>&1; then
    exec ./mpvi-flash-gui --no-sandbox "$@"
fi

exec ./mpvi-flash-gui "$@"
