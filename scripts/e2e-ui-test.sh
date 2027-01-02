#!/usr/bin/env bash
# Reproducible X11 visual E2E harness for Tinaflow tray popovers.

set -u
set -o pipefail

ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
INVOCATION_CWD=$(pwd -P)
HELPER="$ROOT/scripts/e2e-ui-x11-helper.py"
OUT_DIR="$ROOT/target/e2e-ui"
BINARY=""
USE_INSTALLED=0
DEB_PATH=""
BUILD_DEB=0
INSTALL_DEPS=0
ORIGINAL_ARGS=("$@")

usage() {
    cat <<'USAGE'
Usage: scripts/e2e-ui-test.sh [options]

Runs Tinaflow in an isolated Xvfb X11 session with a real top panel,
StatusNotifierWatcher, D-Bus tray menu, and synthetic X11 pointer clicks.

Options:
  --binary PATH     Run this Tinaflow binary instead of building one
  --installed       Run the already-installed tinaflow from PATH
  --deb PATH        Install this .deb with dpkg and test /usr/bin/tinaflow
  --build-deb       Build packaging/deb, install it, and test it
  --out-dir DIR     Artifact directory (default: target/e2e-ui)
  --install-deps    Install missing Ubuntu packages with apt, then run
  -h, --help        Show this help

Artifacts are written to target/e2e-ui/<timestamp>-<pid>/ (also linked from
target/e2e-ui/latest). The harness exits nonzero when any one-click open,
one-click close, rendering, anchoring, layout, or unexpected-log check fails.
USAGE
}

for arg in "$@"; do
    if [[ $arg == "-h" || $arg == "--help" ]]; then
        usage
        exit 0
    fi
done

while (($#)); do
    case $1 in
        --binary)
            BINARY=${2:?--binary needs a path}
            shift 2
            ;;
        --installed)
            USE_INSTALLED=1
            shift
            ;;
        --deb)
            DEB_PATH=${2:?--deb needs a path}
            shift 2
            ;;
        --build-deb)
            BUILD_DEB=1
            shift
            ;;
        --out-dir)
            OUT_DIR=${2:?--out-dir needs a path}
            shift 2
            ;;
        --install-deps)
            INSTALL_DEPS=1
            shift
            ;;
        *)
            echo "Unknown option: $1" >&2
            usage >&2
            exit 2
            ;;
    esac
done

absolutize_path() {
    case $1 in
        /*) readlink -m "$1" ;;
        *) readlink -m "$INVOCATION_CWD/$1" ;;
    esac
}

if [[ -n $BINARY ]]; then
    BINARY=$(absolutize_path "$BINARY")
fi
if [[ -n $DEB_PATH ]]; then
    DEB_PATH=$(absolutize_path "$DEB_PATH")
fi
OUT_DIR=$(absolutize_path "$OUT_DIR")

install_deps() {
    sudo apt-get update -qq && sudo DEBIAN_FRONTEND=noninteractive apt-get install -y \
        xvfb openbox xdotool x11-utils x11-apps xauth imagemagick dbus-x11 \
        python3 python3-tk python3-dbus python3-gi python3-pil python3-xlib
}

missing_commands=()
for command_name in Xvfb openbox xdotool xprop xwininfo xdpyinfo import dbus-run-session xauth python3; do
    if ! command -v "$command_name" >/dev/null 2>&1; then
        missing_commands+=("$command_name")
    fi
done
missing_python=()
if ! python3 - <<'PY' >/dev/null 2>&1
import dbus
import gi
import PIL
import tkinter
import Xlib
PY
then
    missing_python+=("dbus/gi/PIL/tkinter/Xlib")
fi

if ((${#missing_commands[@]} || ${#missing_python[@]})); then
    if ((INSTALL_DEPS)); then
        install_deps || {
            echo "Could not install the E2E system dependencies." >&2
            exit 2
        }
    else
        echo "Missing E2E dependencies: ${missing_commands[*]} ${missing_python[*]}" >&2
        echo "Install them with: sudo apt-get install xvfb openbox xdotool x11-utils x11-apps xauth imagemagick dbus-x11 python3-tk python3-dbus python3-gi python3-pil python3-xlib" >&2
        echo "Or rerun with --install-deps." >&2
        exit 2
    fi
fi

if [[ -z ${TINAFLOW_E2E_DBUS:-} ]]; then
    export TINAFLOW_E2E_DBUS=1
    exec dbus-run-session -- "$0" "${ORIGINAL_ARGS[@]}"
fi

cd "$ROOT" || exit 2
RUN_ID="$(date +%Y%m%d-%H%M%S)-$$"
RUN_DIR="$OUT_DIR/$RUN_ID"
mkdir -p "$RUN_DIR/control" "$RUN_DIR/xdg/config" "$RUN_DIR/xdg/data" "$RUN_DIR/xdg/state" "$RUN_DIR/xdg/cache"
ln -sfn "$RUN_DIR" "$OUT_DIR/latest"
export XAUTHORITY="$RUN_DIR/Xauthority"

if ((BUILD_DEB)); then
    ./packaging/deb/build-deb.sh >"$RUN_DIR/deb-build.log" 2>&1
    build_rc=$?
    if ((build_rc != 0)); then
        echo "Building the Debian package failed; see $RUN_DIR/deb-build.log" >&2
        exit 2
    fi
    version=${TINAFLOW_VERSION:-$(sed -n 's/^Version: //p' packaging/deb/control)}
    arch=$(dpkg --print-architecture)
    DEB_PATH="$ROOT/target/deb/tinaflow_${version}_${arch}.deb"
    if [[ ! -f $DEB_PATH ]]; then
        echo "The Debian package build did not produce $DEB_PATH" >&2
        exit 2
    fi
fi

run_root_logged() {
    local log=$1 output rc
    shift
    output=$(sudo "$@" 2>&1)
    rc=$?
    printf '%s\n' "$output" >>"$log"
    return "$rc"
}

if [[ -n $DEB_PATH ]]; then
    run_root_logged "$RUN_DIR/deb-install.log" dpkg -i "$DEB_PATH"
    install_rc=$?
    if ((install_rc != 0)); then
        run_root_logged "$RUN_DIR/deb-install.log" apt-get install -f -y
        run_root_logged "$RUN_DIR/deb-install.log" dpkg -i "$DEB_PATH"
        install_rc=$?
    fi
    if ((install_rc != 0)); then
        echo "Installing $DEB_PATH failed; see $RUN_DIR/deb-install.log" >&2
        exit 2
    fi
    BINARY=/usr/bin/tinaflow
elif ((USE_INSTALLED)); then
    BINARY=$(command -v tinaflow 2>/dev/null || true)
    if [[ -z $BINARY ]]; then
        echo "--installed was requested, but tinaflow is not on PATH" >&2
        exit 2
    fi
elif [[ -z $BINARY ]]; then
    cargo build --release --bin tinaflow --locked --target-dir "$ROOT/target" >"$RUN_DIR/cargo-build.log" 2>&1
    build_rc=$?
    if ((build_rc != 0)); then
        echo "Building Tinaflow failed; see $RUN_DIR/cargo-build.log" >&2
        exit 2
    fi
    BINARY="$ROOT/target/release/tinaflow"
fi
BINARY=$(readlink -f "$BINARY")
if [[ ! -x $BINARY ]]; then
    echo "Tinaflow binary is not executable: $BINARY" >&2
    exit 2
fi

export XDG_CONFIG_HOME="$RUN_DIR/xdg/config"
export XDG_DATA_HOME="$RUN_DIR/xdg/data"
export XDG_STATE_HOME="$RUN_DIR/xdg/state"
export XDG_CACHE_HOME="$RUN_DIR/xdg/cache"
export XDG_SESSION_TYPE=x11
export XDG_CURRENT_DESKTOP=Openbox
export DESKTOP_SESSION=openbox
unset WAYLAND_DISPLAY WAYLAND_SOCKET SWAYSOCK HYPRLAND_INSTANCE_SIGNATURE

mkdir -p "$XDG_CONFIG_HOME/tinaflow" "$XDG_DATA_HOME/tinaflow/models" "$XDG_STATE_HOME/tinaflow"
cat >"$XDG_CONFIG_HOME/tinaflow/config.toml" <<'EOF'
hotkey = "Super+Shift+D"
confirm_stop_with_enter = true
auto_copy_on_focus_failure = true
history_limit = 200

[stt]
engine = "tiny_asr"
language = "auto"
model_name = "en-es-it-pt"
EOF
printf 'e2e placeholder model\n' >"$XDG_DATA_HOME/tinaflow/models/en-es-it-pt.tzf"
printf 'e2e placeholder vad\n' >"$XDG_DATA_HOME/tinaflow/models/silero_vad.onnx"
NOW=$(date +%s)
cat >"$XDG_STATE_HOME/tinaflow/history.json" <<EOF
[
  {
    "id": "e2e-history-1",
    "timestamp_unix": $NOW,
    "text": "Visual end-to-end history entry.",
    "language": "en",
    "delivery": "saved_for_copy"
  }
]
EOF

failures=()
checks=()
xvfb_pid=""
wm_pid=""
host_pid=""
daemon_pid=""
DISPLAY_NUM=""

cleanup() {
    trap - EXIT INT TERM
    if [[ -n $daemon_pid ]] && kill -0 "$daemon_pid" 2>/dev/null; then
        kill -TERM "$daemon_pid" 2>/dev/null
        for _ in $(seq 1 30); do
            kill -0 "$daemon_pid" 2>/dev/null || break
            sleep 0.1
        done
        kill -KILL "$daemon_pid" 2>/dev/null || true
    fi
    for pid in "$host_pid" "$wm_pid" "$xvfb_pid"; do
        if [[ -n $pid ]] && kill -0 "$pid" 2>/dev/null; then
            kill -TERM "$pid" 2>/dev/null || true
        fi
    done
    if [[ -d $XDG_STATE_HOME/tinaflow/logs ]]; then
        cp -a "$XDG_STATE_HOME/tinaflow/logs" "$RUN_DIR/tinaflow-state-logs" 2>/dev/null || true
    fi
}
trap cleanup EXIT INT TERM

fatal_infrastructure() {
    echo "E2E infrastructure failure: $1" >&2
    echo "Artifacts: $RUN_DIR" >&2
    exit 2
}

wait_file() {
    local path=$1 timeout_ms=$2 start now
    start=$(date +%s%3N)
    while :; do
        [[ -s $path ]] && return 0
        now=$(date +%s%3N)
        ((now - start >= timeout_ms)) && return 1
        sleep 0.05
    done
}

window_id_for_title() {
    local title=$1
    xdotool search --onlyvisible --name "^${title}$" 2>/dev/null | head -n 1
}

wait_window() {
    local title=$1 timeout_ms=$2 start now id
    start=$(date +%s%3N)
    while :; do
        id=$(window_id_for_title "$title")
        if [[ -n $id ]]; then
            printf '%s\n' "$id"
            return 0
        fi
        now=$(date +%s%3N)
        ((now - start >= timeout_ms)) && return 1
        sleep 0.05
    done
}

wait_window_gone() {
    local title=$1 timeout_ms=$2 start now
    start=$(date +%s%3N)
    while :; do
        [[ -z $(window_id_for_title "$title") ]] && return 0
        now=$(date +%s%3N)
        ((now - start >= timeout_ms)) && return 1
        sleep 0.05
    done
}

window_geometry() {
    local id=$1
    xdotool getwindowgeometry --shell "$id" 2>/dev/null | awk '
        /^X=/ { x = substr($0, 3) }
        /^Y=/ { y = substr($0, 3) }
        /^WIDTH=/ { width = substr($0, 7) }
        /^HEIGHT=/ { height = substr($0, 8) }
        END { printf "%s %s %s %s\n", x, y, width, height }
    '
}

json_menu_point() {
    python3 - "$RUN_DIR/control/menu.json" "$1" <<'PY'
import json
import sys

with open(sys.argv[1], encoding="utf-8") as source:
    menu = json.load(source)
label = sys.argv[2]
for entry in menu["entries"]:
    if entry["label"] == label:
        print(entry["x"], entry["y"])
        break
else:
    raise SystemExit(1)
PY
}

json_image_failures() {
    python3 - "$1" <<'PY'
import json
import sys

with open(sys.argv[1], encoding="utf-8") as source:
    result = json.load(source)
for failure in result["failures"]:
    print(failure)
PY
}

click_point() {
    local x=$1 y=$2
    xdotool mousemove "$x" "$y" click 1
    return $?
}

capture_screen() {
    import -window root "$1" 2>>"$RUN_DIR/screenshot-errors.log"
}

add_failure() {
    failures+=("$1")
    echo "FAIL: $1"
}

add_check() {
    checks+=("$1")
    echo "PASS: $1"
}

start_x11() {
    for candidate in $(seq 90 140); do
        if [[ ! -e /tmp/.X11-unix/X$candidate ]]; then
            DISPLAY_NUM=$candidate
            break
        fi
    done
    [[ -n $DISPLAY_NUM ]] || fatal_infrastructure "no free X display number was available"
    local cookie
    cookie=$(od -An -N16 -tx1 /dev/urandom | tr -d ' \n')
    : >"$XAUTHORITY"
    chmod 600 "$XAUTHORITY"
    if ! printf 'add :%s . %s\n' "$DISPLAY_NUM" "$cookie" | xauth -q -f "$XAUTHORITY" 2>>"$RUN_DIR/xvfb.log"; then
        fatal_infrastructure "could not create the isolated X11 authority cookie"
    fi
    Xvfb ":$DISPLAY_NUM" -screen 0 1280x800x24 -nolisten tcp -auth "$XAUTHORITY" >"$RUN_DIR/xvfb.log" 2>&1 &
    xvfb_pid=$!
    export DISPLAY=":$DISPLAY_NUM"
    for _ in $(seq 1 100); do
        xdpyinfo >/dev/null 2>&1 && return 0
        sleep 0.05
    done
    fatal_infrastructure "Xvfb did not start; see $RUN_DIR/xvfb.log"
}

start_x11
openbox >"$RUN_DIR/openbox.log" 2>&1 &
wm_pid=$!
python3 "$HELPER" host --state-dir "$RUN_DIR/control" >"$RUN_DIR/tray-host.log" 2>&1 &
host_pid=$!
wait_file "$RUN_DIR/control/host-ready.json" 5000 || fatal_infrastructure "the test StatusNotifier panel did not start; see $RUN_DIR/tray-host.log"

workarea_top=""
for _ in $(seq 1 80); do
    workarea_top=$(xprop -root _NET_WORKAREA 2>/dev/null | sed -n 's/^[^=]*= *[-0-9][-0-9]*, *\([-0-9][-0-9]*\),.*/\1/p' | head -n 1)
    [[ $workarea_top == "28" ]] && break
    sleep 0.05
done
if [[ $workarea_top != "28" ]]; then
    fatal_infrastructure "Openbox did not expose the panel work-area strut (top=$workarea_top); see openbox.log and tray-host.log"
fi
xprop -root _NET_WORKAREA >"$RUN_DIR/workarea.txt" 2>&1 || true

"$BINARY" daemon >"$RUN_DIR/daemon.stdout.log" 2>"$RUN_DIR/daemon.stderr.log" &
daemon_pid=$!
if ! wait_file "$RUN_DIR/control/item-ready.json" 10000; then
    if ! kill -0 "$daemon_pid" 2>/dev/null; then
        fatal_infrastructure "the Tinaflow daemon exited before registering its tray; see daemon.stderr.log"
    fi
    fatal_infrastructure "the Tinaflow tray did not register with the StatusNotifierWatcher; see daemon.stderr.log and tray-host.log"
fi

ICON_POINT=$(python3 - "$RUN_DIR/control/host-ready.json" <<'PY'
import json
import sys
with open(sys.argv[1], encoding="utf-8") as source:
    host = json.load(source)
print(host["icon_x"], host["icon_y"])
PY
)
read -r ICON_X ICON_Y <<<"$ICON_POINT"

run_case() {
    local slug=$1 label=$2 title=$3 expected_width=$4 expected_height=$5
    local menu_point item_x item_y open_start open_end window_id geometry x y width height
    local stable_geometry stable_x stable_y stable_width stable_height close_x close_y screenshot analysis
    rm -f "$RUN_DIR/control/menu.json"
    click_point "$ICON_X" "$ICON_Y" || {
        add_failure "$label: could not click the tray icon"
        return
    }
    if ! wait_file "$RUN_DIR/control/menu.json" 3000; then
        add_failure "$label: tray menu did not open after one tray-icon click"
        return
    fi
    menu_point=$(json_menu_point "$label") || {
        add_failure "$label: menu item was not present in the D-Bus tray menu"
        click_point "$ICON_X" "$ICON_Y" >/dev/null 2>&1 || true
        return
    }
    read -r item_x item_y <<<"$menu_point"
    open_start=$(date +%s%3N)
    click_point "$item_x" "$item_y" || {
        add_failure "$label: could not click the D-Bus menu item"
        return
    }
    window_id=$(wait_window "$title" 4000)
    if [[ -z $window_id ]]; then
        add_failure "$label: popover did not open after one menu-item click"
        capture_screen "$RUN_DIR/${slug}-open-failure.png"
        return
    fi
    open_end=$(date +%s%3N)
    screenshot="$RUN_DIR/${slug}-open.png"
    capture_screen "$screenshot"
    geometry=$(window_geometry "$window_id")
    read -r x y width height <<<"$geometry"
    if [[ -z $x || -z $width ]]; then
        add_failure "$label: opened popover geometry could not be read"
    else
        if ((y < 28)); then
            add_failure "$label: popover is not anchored below the 28px top panel (y=$y)"
        fi
        if ((width != expected_width || height != expected_height)); then
            add_failure "$label: initial size is ${width}x${height}, expected ${expected_width}x${expected_height}"
        fi
        sleep 1
        stable_geometry=$(window_geometry "$window_id")
        read -r stable_x stable_y stable_width stable_height <<<"$stable_geometry"
        if [[ -n $stable_width ]] && ((stable_width != width || stable_height != height || stable_x != x || stable_y != y)); then
            add_failure "$label: popover moved or resized after opening (${x},${y} ${width}x${height} -> ${stable_x},${stable_y} ${stable_width}x${stable_height})"
        fi
        analysis="$RUN_DIR/${slug}-analysis.json"
        python3 "$HELPER" check-image \
            --image "$screenshot" \
            --output "$analysis" \
            --page "$slug" \
            --x "$x" --y "$y" --width "$width" --height "$height" >"$RUN_DIR/${slug}-image-check.log" 2>&1
        while IFS= read -r image_failure; do
            [[ -n $image_failure ]] && add_failure "$image_failure"
        done < <(json_image_failures "$analysis" 2>/dev/null)
        close_x=$((x + width - 32))
        close_y=$((y + 30))
        click_point "$close_x" "$close_y" || {
            add_failure "$label: could not click the popover close button"
            return
        }
        if wait_window_gone "$title" 3500; then
            add_check "$label opened after one click in $((open_end - open_start))ms and closed after one X click"
        else
            add_failure "$label: popover did not close after one X click"
            capture_screen "$RUN_DIR/${slug}-close-failure.png"
        fi
    fi
}

run_case hotkey "Configure Hotkey" "Configure Hotkey" 454 360
run_case history "STT History" "STT History" 454 500
run_case uninstall "Uninstall" "Uninstall" 454 740

log_hits="$RUN_DIR/error-scan.txt"
{
    grep -Ein "traceback|panic|dbus.*error|error" "$RUN_DIR/tray-host.log" "$RUN_DIR/daemon.stderr.log" 2>/dev/null || true
} >"$log_hits"
if [[ -s $log_hits ]]; then
    add_failure "unexpected UI/D-Bus errors were logged; see error-scan.txt"
fi

{
    if ((${#failures[@]} == 0)); then
        echo "E2E RESULT: PASS"
    else
        echo "E2E RESULT: FAIL (${#failures[@]} failure(s))"
    fi
    echo "Binary: $BINARY"
    echo "Artifacts: $RUN_DIR"
    echo
    echo "Successful checks:"
    if ((${#checks[@]})); then
        printf '  - %s\n' "${checks[@]}"
    else
        echo "  (none)"
    fi
    echo
    echo "Failures:"
    if ((${#failures[@]})); then
        printf '  - %s\n' "${failures[@]}"
    else
        echo "  (none)"
    fi
} | tee "$RUN_DIR/report.txt"

if ((${#failures[@]})); then
    exit 1
fi
exit 0
