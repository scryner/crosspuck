#!/usr/bin/env bash
set -euo pipefail

usage() {
  cat <<'USAGE'
Usage:
  tools/smoke-check.sh [--bottle NAME | --bottle-path PATH] [--log-file PATH]
                       [--expect-backend fex|minhook]

Checks the CrossOver bottle files and scans the CrossPuck driver log for the
minimum markers expected after a Steam smoke test. With --expect-backend,
check only the latest hook installation attempt and require a Steam attach.
USAGE
}

bottle_name=""
bottle_path=""
log_file=""
expected_backend=""

while [[ $# -gt 0 ]]; do
  case "$1" in
    --bottle)
      bottle_name="${2:?missing value for --bottle}"
      shift 2
      ;;
    --bottle-path)
      bottle_path="${2:?missing value for --bottle-path}"
      shift 2
      ;;
    --log-file)
      log_file="${2:?missing value for --log-file}"
      shift 2
      ;;
    --expect-backend)
      expected_backend="${2:?missing value for --expect-backend}"
      case "$expected_backend" in
        fex|minhook) ;;
        *) usage >&2; exit 2 ;;
      esac
      shift 2
      ;;
    --help|-h)
      usage
      exit 0
      ;;
    *)
      echo "Unknown option: $1" >&2
      usage >&2
      exit 2
      ;;
  esac
done

if [[ -z "$bottle_path" ]]; then
  bottles_root="$HOME/Library/Application Support/CrossOver/Bottles"
  if [[ -z "$bottle_name" ]]; then
    bottle_name="Steam"
  fi
  bottle_path="$bottles_root/$bottle_name"
else
  bottle_name="$(basename "$bottle_path")"
fi

if [[ ! -d "$bottle_path/drive_c" ]]; then
  echo "FAIL bottle not found: $bottle_path"
  exit 1
fi

steam_exe="$bottle_path/drive_c/Program Files (x86)/Steam/steam.exe"
if [[ ! -f "$steam_exe" ]]; then
  steam_exe="$(find "$bottle_path/drive_c" -type f -iname steam.exe -print -quit)"
fi
if [[ -z "$steam_exe" ]]; then
  echo "FAIL Steam.exe not found in bottle"
  exit 1
fi
steam_dir="$(dirname "$steam_exe")"
driver_dll="$steam_dir/hid.dll"
legacy_env_reg="$bottle_path/crosspuck-driver-env.reg"
wine_override_reg="$bottle_path/crosspuck-wine-override.reg"

if [[ -z "$log_file" ]]; then
  log_file="$steam_dir/crosspuck-driver.log"
fi

failures=0
check_file() {
  local label="$1"
  local path="$2"
  if [[ -f "$path" ]]; then
    echo "OK   $label: $path"
  else
    echo "FAIL $label missing: $path"
    failures=$((failures + 1))
  fi
}

log_start=1
log_matches() {
  [[ -f "$log_file" && "$log_start" -gt 0 ]] || return 1
  LC_ALL=C awk -v start="$log_start" -v pattern="$1" '
    NR >= start && $0 ~ pattern { found = 1; exit }
    END { exit !found }
  ' "$log_file"
}

check_log() {
  local label="$1"
  local pattern="$2"
  if log_matches "$pattern"; then
    echo "OK   log marker: $label"
  else
    echo "WARN log marker missing: $label"
  fi
}

check_optional_log() {
  local label="$1"
  local pattern="$2"
  if log_matches "$pattern"; then
    echo "OK   optional log marker: $label"
  else
    echo "INFO optional log marker missing: $label"
  fi
}

check_file "installed driver" "$driver_dll"
check_file "driver log" "$log_file"

if [[ -f "$legacy_env_reg" ]]; then
  echo "WARN legacy env registry file present and no longer used: $legacy_env_reg"
fi
if [[ -f "$wine_override_reg" ]]; then
  echo "OK   loader-only Wine override file: $wine_override_reg"
fi

if [[ -n "$expected_backend" && -f "$log_file" ]]; then
  # Include failures so a previous working launch cannot mask a regression.
  log_start="$(LC_ALL=C awk '
    /hook groups installed|hook install failed|attach worker panicked/ { start = NR }
    END { print start + 0 }
  ' "$log_file")"
  if log_matches "hook groups installed backend=$expected_backend core_hid=true setupapi=true " &&
     log_matches "crosspuck-driver attached .*process=[Ss][Tt][Ee][Aa][Mm][.][Ee][Xx][Ee] .*bridge_connect_allowed=true"; then
    echo "OK   latest Steam hook backend: $expected_backend"
    if log_matches 'sdl_hooks=0[[:space:]]*$'; then
      echo "WARN SDL HID hooks unavailable, check the Win32 HID path"
    fi
  else
    echo "FAIL latest Steam attach missing or hook backend differs from $expected_backend"
    failures=$((failures + 1))
  fi
else
  check_log "DLL attach" "crosspuck-driver attached"
fi
check_log "host bridge connection success" "(startup|lazy) bridge connect ok"
check_log "HID discovery or caps" "HidP_GetCaps|SetupDi|CreateFile|SDL_hid_enumerate|SDL_hid_open_path"
check_optional_log "hook install" "hook install ok|hook groups installed"
check_optional_log "connection worker recovery (required for late-start test)" "bridge connect ok reason=connection worker"
check_optional_log "trace input/feature/write" "ReadFile|HidD_GetInputReport|HidD_GetFeature|HidD_SetFeature|HidD_SetOutputReport|WriteFile|SDL_hid_read_timeout|SDL_hid_get_feature_report|SDL_hid_send_feature_report|SDL_hid_write"
check_optional_log "trace DeviceIoControl" "DeviceIoControl"

if [[ "$failures" -gt 0 ]]; then
  exit 1
fi

echo
echo "Bottle: $bottle_name"
echo "Steam:  $steam_exe"
echo "Log:    $log_file"
echo
echo "WARN markers indicate required smoke signals. INFO optional markers are expected to be absent unless debug/trace logging is enabled or the relevant UI path was exercised."
