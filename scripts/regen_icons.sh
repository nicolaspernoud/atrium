#!/usr/bin/env bash
# Regenerates frontend/lib/components/icons.dart (the `roundedIcons` map)
# from a Flutter-style material icons.dart source.
#
# Usage:
#   scripts/regen_icons.sh [SOURCE]
#
# SOURCE is either:
#   - a URL (default: flutter master's packages/flutter/lib/src/material/icons.dart)
#   - a local file path, e.g. the material_ui copy in the pub cache
#     (~/.pub-cache/hosted/pub.dev/material_ui-X.Y.Z/lib/src/icons.dart),
#     useful when flutter master is ahead of the material_ui release in use.
set -euo pipefail

SRC="${1:-https://raw.githubusercontent.com/flutter/flutter/master/packages/flutter/lib/src/material/icons.dart}"

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TARGET="$REPO_ROOT/frontend/lib/components/icons.dart"

TMPDIR=$(mktemp -d)
cleanup() {
  rm -rf "$TMPDIR"
}
trap cleanup EXIT

# Fetch the source (URL or local file).
if [[ "$SRC" == http://* || "$SRC" == https://* ]]; then
  curl -fsS "$SRC" -o "$TMPDIR/icons_source.dart"
else
  cp "$SRC" "$TMPDIR/icons_source.dart"
fi

# Extract every `<name>_rounded` constant, sort by the full constant name
# (the convention the map has always used), and emit map entries keyed by
# the name without the `_rounded` suffix.
{
  printf "import 'package:material_ui/material_ui.dart';\n\n"
  printf "// Update from %s\n\n" "$SRC"
  printf "const Map<String, IconData> roundedIcons = {\n"
  grep -oE '^  static const IconData [a-z0-9_]+_rounded = ' "$TMPDIR/icons_source.dart" |
    awk '{print $4}' |
    LC_ALL=C sort |
    awk '{ printf "  \"%s\": Icons.%s,\n", substr($1, 1, length($1)-8), $1 }'
  printf "};\n"
} >"$TMPDIR/icons.dart"

# Sanity gate: a failed fetch/extraction must not clobber the target file.
ENTRIES=$(grep -c '": Icons\.' "$TMPDIR/icons.dart" || true)
if [ "$ENTRIES" -lt 2100 ]; then
  echo "error: extracted only $ENTRIES icons (expected ~2200); $TARGET left untouched" >&2
  exit 1
fi

dart format "$TMPDIR/icons.dart" >/dev/null
mv "$TMPDIR/icons.dart" "$TARGET"
echo "Regenerated $TARGET ($ENTRIES icons) from $SRC"