# shellcheck shell=bash
# Shared checks for the Apple-silicon Nightly scripts (nightly.sh).
# Stable packaging (package.sh, verify.sh) does not source this file.

MAC_NIGHTLY_APP='CraftAnything Nightly.app'
MAC_NIGHTLY_ID='ai.storyteller.craft-anything.nightly'
MAC_NIGHTLY_SECRETS=(APPLE_CERTIFICATE APPLE_CERTIFICATE_PASSWORD KEYCHAIN_PASSWORD APPLE_ID APPLE_PASSWORD APPLE_TEAM_ID)

mac_nightly_die() { printf 'error: %s\n' "$*" >&2; exit 2; }

mac_nightly_cpu() {
  case "$1" in
    aarch64) echo arm64 ;;
    x86_64) echo x86_64 ;;
    *) return 1 ;;
  esac
}

mac_nightly_version_from_asset() {
  local name="$1" version
  [[ "$name" =~ ^craft-anything-(.+)-macos-(aarch64|x86_64)-nightly\.zip$ ]] || return 1
  version="${BASH_REMATCH[1]}"
  [[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+-nightly\.[0-9]{8}\.[0-9]+\.[0-9]+\.g[0-9a-f]{12}$ ]] || return 1
  printf '%s\n' "$version"
}

mac_nightly_require_secrets() {
  local name
  for name in "${MAC_NIGHTLY_SECRETS[@]}"; do
    [[ -n "${!name:-}" ]] || mac_nightly_die "$name is not set: Nightly signing and notarization are required, with no ad-hoc fallback"
  done
  [[ "$APPLE_TEAM_ID" =~ ^[A-Z0-9]{10}$ ]] || mac_nightly_die 'APPLE_TEAM_ID is not an Apple team ID'
  if [[ -n "${NIGHTLY_APPLE_TEAM_ID:-}" && "$NIGHTLY_APPLE_TEAM_ID" != "$APPLE_TEAM_ID" ]]; then
    mac_nightly_die 'the signing team differs from the reviewed Nightly team (NIGHTLY_APPLE_TEAM_ID)'
  fi
}

mac_nightly_identity_is_team() {
  local line="$1" identity="$2" team="$3"
  [[ "$line" == *" $identity "* && "$line" == *'"Developer ID Application: '*" ($team)\""* ]]
}

mac_nightly_check_signature() {
  local details="$1" team="$2" ok=0
  grep -Fqx "Identifier=$MAC_NIGHTLY_ID" <<<"$details" || { echo "error: the bundle is not signed as $MAC_NIGHTLY_ID" >&2; ok=1; }
  grep -q '^Authority=Developer ID Application:' <<<"$details" || { echo 'error: not signed with a Developer ID Application identity' >&2; ok=1; }
  grep -qx "TeamIdentifier=$team" <<<"$details" || { echo 'error: signed by a different team' >&2; ok=1; }
  grep -q '^Timestamp=' <<<"$details" || { echo 'error: the signature has no secure timestamp' >&2; ok=1; }
  grep -Eq '^CodeDirectory .*flags=0x[0-9a-f]+\([^)]*runtime' <<<"$details" || { echo 'error: not signed with the hardened runtime' >&2; ok=1; }
  return "$ok"
}

mac_nightly_check_assessment() {
  grep -q 'accepted' <<<"$1" && grep -qx 'source=Notarized Developer ID' <<<"$1"
}

mac_nightly_check_zip_entries() {
  python3 -I - "$1" "$MAC_NIGHTLY_APP" <<'PY' || mac_nightly_die 'the archive has an entry outside the bundle, a link or a special file'
import stat, sys, zipfile
archive, app = sys.argv[1:]
with zipfile.ZipFile(archive) as z:
    for info in z.infolist():
        name = info.filename
        parts = name.rstrip("/").split("/")
        mode = info.external_attr >> 16
        if (name.startswith("/") or "\\" in name or "\0" in name or parts[0] != app
                or any(part in ("", ".", "..") for part in parts)
                or stat.S_IFMT(mode) not in (0, stat.S_IFREG, stat.S_IFDIR)):
            sys.exit(f"refused entry: {name!r}")
PY
}

mac_nightly_check_bundle() {
  local cpu
  cpu="$(mac_nightly_cpu "$3")" || mac_nightly_die 'unsupported macOS CPU'
  local payload="$1" version="$2" app entries plist key value
  app="$payload/$MAC_NIGHTLY_APP"
  entries="$(ls -A "$payload")"
  [[ "$entries" == "$MAC_NIGHTLY_APP" && -d "$app" && ! -L "$app" ]] || mac_nightly_die "the archive must hold exactly $MAC_NIGHTLY_APP"
  [[ -z "$(find "$payload" ! -type f ! -type d -print -quit)" ]] || mac_nightly_die 'the bundle contains links or special files'
  [[ "$(ls -A "$app/Contents/MacOS")" == CraftAnything ]] || mac_nightly_die 'Contents/MacOS must hold only the CraftAnything GUI (no CLI)'
  [[ -f "$app/Contents/MacOS/CraftAnything" && -x "$app/Contents/MacOS/CraftAnything" ]] || mac_nightly_die 'missing executable GUI'
  [[ "$(lipo -archs "$app/Contents/MacOS/CraftAnything")" == "$cpu" ]] || mac_nightly_die "the GUI must be thin $cpu"
  plist="$app/Contents/Info.plist"
  for key in CFBundleIdentifier CFBundleExecutable CraftAnythingVersion; do
    value="$(plutil -extract "$key" raw -o - "$plist")" || mac_nightly_die "Info.plist has no $key"
    case "$key" in
      CFBundleIdentifier) [[ "$value" == "$MAC_NIGHTLY_ID" ]] ;;
      CFBundleExecutable) [[ "$value" == CraftAnything ]] ;;
      CraftAnythingVersion) [[ "$value" == "$version" ]] ;;
    esac || mac_nightly_die "Info.plist $key is not the prepared Nightly identity"
  done
  for key in CFBundleDocumentTypes CFBundleURLTypes UTExportedTypeDeclarations UTImportedTypeDeclarations; do
    if plutil -extract "$key" xml1 -o - "$plist" >/dev/null 2>&1; then mac_nightly_die "Nightly declares $key"; fi
  done
}

mac_nightly_validate_staple() {
  local target="$1" attempt
  for attempt in 1 2 3 4 5; do
    xcrun stapler validate "$target" && return 0
    [[ "$attempt" = 5 ]] || sleep $((attempt * 20))
  done
  return 1
}
