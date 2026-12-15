#!/bin/sh
# User-level install, no sudo.  Usage: ./install.sh [tag]     (default tag: prereg-v1)
# Installs ONLY what is committed under the tag, never the working copy.
set -eu
tag=${1:-prereg-v1}
cd "$(dirname "$0")"
commit=$(git rev-parse --verify "refs/tags/$tag^{commit}")
git show "$tag:research/collector/install.sh" | cmp -s - install.sh ||
  { echo "install.sh differs from the tagged version; not installing" >&2; exit 1; }
freeze=$(git show "$tag:research/PLAN-kalshi-longshot.md" | sed -n 's/.*Freeze time (UTC): `\([0-9T:-]*Z\)`.*/\1/p' | head -1)
[ -n "$freeze" ] || { echo "no freeze time in the tagged plan" >&2; exit 1; }
app="$HOME/Library/Application Support/longshot-collector"
agent="$HOME/Library/LaunchAgents/com.longshot.collector.plist"
mkdir -p "$app" "$HOME/Library/LaunchAgents" "$HOME/Library/Logs"
git show "$tag:research/collector/collect_forward.py" > "$app/collect_forward.py"
printf '{"freeze_utc": "%s", "commit": "%s", "tag": "%s"}\n' "$freeze" "$commit" "$tag" > "$app/config.json"
git show "$tag:research/collector/com.longshot.collector.plist" | sed "s|__HOME__|$HOME|g" > "$agent"
plutil -lint "$agent"
launchctl bootout "gui/$(id -u)/com.longshot.collector" 2>/dev/null || true
launchctl bootstrap "gui/$(id -u)" "$agent"
echo "installed $commit ($tag), freeze $freeze"
